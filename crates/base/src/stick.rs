// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! USB sticks, memory cards and other drives on a USB port: which of them an image may be written to. The window shows what this says, and the admin
//! helper goes by the same rules again before it erases one. A drive that is built in isn't in this list at all.

use std::fs;
use std::path::{Path, PathBuf};

use crate::base64;
use crate::files::mount_table;
use crate::pc::Pc;
use crate::text::bytes_without_escapes;

/// Where drives are mounted that come and go. What is mounted elsewhere belongs to the system.
pub const COMES_AND_GOES: [&str; 3] = ["/run/media/", "/media/", "/mnt/"];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stick {
    /// Such as "sdb".
    pub name: String,
    pub size: u64,
    /// What it calls itself.
    pub about: String,
    /// Another drive has another mark, and so has the same one when it is plugged in again.
    pub mark: String,
    /// The kernel's number for it, such as "8:16".
    pub number: String,
    /// Where something on it is mounted, the innermost first.
    pub places: Vec<PathBuf>,
    /// What isn't mounted now, but can have files.
    pub shut: Vec<Shut>,
    /// Why nothing may be written to it.
    pub no: Option<No>,
}

/// A part, or the whole drive, that nobody can look into now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shut {
    /// The names by which it would be mounted: its label or its id. None are known of an encrypted one, or where udev says nothing.
    pub names: Vec<String>,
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
    /// A line in this file names it, so it belongs to this PC.
    AtStart(&'static str),
}

/// The word in a small file of the kernel.
fn word(folder: &Path, name: &str) -> String {
    fs::read_to_string(folder.join(name)).map(|text| text.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default()
}

fn names_in(folder: &Path) -> Vec<String> {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = all.map(|one| one.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// The way of a USB port or of a card reader through the hardware. None: the drive is built in.
fn way(pc: &Pc, name: &str) -> Option<PathBuf> {
    let usual = name.len() < 30 && name.bytes().all(|b| b.is_ascii_alphanumeric());
    let folder = pc.path(format!("/sys/block/{name}"));
    let way = fs::read_link(&folder).ok().filter(|_| usual)?;
    if name.starts_with("mmcblk") {
        return (word(&folder, "device/type") == "SD").then_some(way); // the others are memory on the mainboard
    }
    if !name.starts_with("sd") {
        return None; // such as sr0, a drive for discs
    }
    let parts: Vec<String> = way.iter().map(|part| part.to_string_lossy().into_owned()).collect();
    let bus = parts.iter().position(|part| part.strip_prefix("usb").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))?;
    // the kernel says of a port when nothing can be plugged in there. The slot of a card reader is still for cards that come and go
    let mut port = folder.parent()?.to_path_buf();
    let fixed = parts.iter().enumerate().any(|(n, part)| {
        port.push(part);
        n > bus && word(&port, "removable") == "fixed"
    });
    (!fixed || word(&folder, "removable") == "1").then_some(way)
}

/// As udev writes a label into the name of a link: what isn't usual in names becomes "\x20" and the like.
fn as_link(label: &str) -> String {
    let usual = |c: char| c.is_ascii_alphanumeric() || "#+-.:=@_".contains(c) || !c.is_ascii();
    label.chars().map(|c| if usual(c) { c.to_string() } else { format!("\\x{:02x}", c as u32) }).collect()
}

/// What a line of fstab or crypttab means: the name of the drive or of a part of it.
fn meant(pc: &Pc, what: &str) -> Option<String> {
    let what = String::from_utf8_lossy(&bytes_without_escapes(what.as_bytes())).into_owned();
    let path = match what.split_once('=').filter(|_| !what.starts_with('/')) {
        None => what,
        Some((key, value)) => format!("/dev/disk/by-{}/{}", key.to_lowercase(), as_link(value.trim_matches('"'))),
    };
    let path = Path::new(&path);
    path.starts_with("/dev").then_some(())?;
    let to = fs::read_link(pc.path(path)).unwrap_or_else(|_| path.into());
    Some(to.file_name()?.to_string_lossy().into_owned())
}

fn at_start(pc: &Pc, own: &[String]) -> Option<No> {
    for (file, place) in [("/etc/fstab", 0), ("/etc/crypttab", 1)] {
        let text = pc.read(file).unwrap_or_default();
        let lines = text.lines().filter(|line| !line.trim_start().starts_with('#'));
        if lines.filter_map(|line| meant(pc, line.split_whitespace().nth(place)?)).any(|name| own.contains(&name)) {
            return Some(No::AtStart(file));
        }
    }
    None
}

/// What udev has found out about this one. None: it has no files, or they are only for reading, as on the stick that an image was written to.
fn shut(pc: &Pc, number: &str) -> Option<Shut> {
    let Some(text) = pc.read(format!("/run/udev/data/b{number}")) else { return Some(Shut::default()) };
    let of = |key: &str| text.lines().find_map(|line| line.strip_prefix("E:ID_FS_")?.strip_prefix(key)?.strip_prefix('=')).unwrap_or_default();
    match (of("USAGE"), of("TYPE")) {
        ("filesystem", "iso9660" | "udf" | "squashfs" | "erofs") => None,
        ("filesystem", _) => Some(Shut { names: [of("LABEL"), of("UUID")].into_iter().filter(|name| !name.is_empty()).map(String::from).collect() }),
        ("crypto" | "raid", _) => Some(Shut::default()),
        _ => None,
    }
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

impl Stick {
    /// Could this path, which isn't there now, be on a part that isn't mounted? Desktops mount a drive below the name of the user, and call the
    /// folder like its label or its id, with a number behind it when there is one already. Of other places nobody can know.
    pub fn could_have(&self, pc: &Pc, path: &Path) -> bool {
        let users = pc.read("/etc/passwd").unwrap_or_default();
        let is_user = |name: &str| users.lines().any(|line| line.split(':').next() == Some(name));
        let place = ["/run/media/", "/media/"].iter().find_map(|top| {
            let mut parts = path.strip_prefix(top).ok()?.iter().map(|part| part.to_string_lossy().into_owned());
            is_user(&parts.next()?).then(|| parts.next())?
        });
        let plain = |name: &str| name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect::<String>();
        let is_it = |name: &String, place: &str| plain(place).strip_prefix(&plain(name)).is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()));
        self.shut.iter().any(|part| match &place {
            Some(place) if !part.names.is_empty() => part.names.iter().any(|name| is_it(name, place)),
            _ => true,
        })
    }
}

/// None: it is built in, or it isn't there.
pub fn one(pc: &Pc, name: &str) -> Option<Stick> {
    let way = way(pc, name)?;
    let folder = pc.path(format!("/sys/block/{name}"));
    let size = word(&folder, "size").parse::<u64>().ok()?.checked_mul(512).filter(|size| *size > 0)?; // a reader without a card has none
    let number = word(&folder, "dev");
    let parts: Vec<String> = names_in(&folder).into_iter().filter(|part| folder.join(part).join("partition").exists()).collect();
    let own: Vec<String> = std::iter::once(name.to_string()).chain(parts.iter().cloned()).collect();
    let mut numbers: Vec<String> = parts.iter().map(|part| word(&folder.join(part), "dev")).collect();
    numbers.push(number.clone());
    let is_own = |source: &Path| source.strip_prefix("/dev").ok().and_then(Path::to_str).is_some_and(|name| own.iter().any(|one| one == name));

    let table = mount_table(pc);
    // a drive with parts has no files of its own
    let of_parts = parts.iter().zip(&numbers).map(|(part, number)| (part.as_str(), number));
    let bearers: Vec<(&str, &String)> = if parts.is_empty() { vec![(name, &number)] } else { of_parts.collect() };
    let open = |part: &str, number: &String| table.iter().any(|m| m.disk == *number || m.source == Path::new("/dev").join(part));
    let shut = bearers.into_iter().filter(|(part, number)| !open(part, number)).filter_map(|(_, number)| shut(pc, number)).collect();
    let mounts = table.into_iter().filter(|m| numbers.contains(&m.disk) || is_own(&m.source));
    let mut places: Vec<PathBuf> = mounts.map(|m| m.place).collect();
    places.sort_by_key(|place| std::cmp::Reverse(place.components().count()));
    let used = places.iter().find(|place| !COMES_AND_GOES.iter().any(|folder| place.starts_with(folder) && *place != Path::new(folder)));
    let swaps = pc.read("/proc/swaps").unwrap_or_default();
    let swaps = swaps.lines().skip(1).filter_map(|line| line.split_whitespace().next()).any(|path| is_own(Path::new(path)));
    let mut held = names_in(&folder.join("holders"));
    held.extend(parts.iter().flat_map(|part| names_in(&folder.join(part).join("holders"))));
    let several = |fs: &PathBuf| Some(names_in(&fs.join("devices"))).is_some_and(|all| all.len() > 1 && all.iter().any(|one| own.contains(one)));
    held.extend(pc.list("/sys/fs/btrfs").iter().filter(|fs| several(fs)).map(|_| "btrfs".to_string()));

    let no = match () {
        () if used.is_some() => used.cloned().map(No::Used),
        () if swaps => Some(No::Swap),
        () if !held.is_empty() => Some(No::Held(held.join(", "))),
        () => at_start(pc, &own).or_else(|| (word(&folder, "ro") == "1").then_some(No::ReadOnly)),
    };
    let about = [word(&folder, "device/vendor"), word(&folder, "device/model"), word(&folder, "device/name")];
    let about = about.into_iter().filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    let mark = [way.to_string_lossy().into_owned(), size.to_string(), number.clone(), word(&folder, "diskseq")].join("\n");
    Some(Stick { name: name.into(), size, about, mark: base64::encode(mark.as_bytes()), number, places, shut, no })
}

pub fn all(pc: &Pc) -> Vec<Stick> {
    names_in(&pc.path("/sys/block")).iter().filter_map(|name| one(pc, name)).collect()
}

/// Made-up drives for the tests of all parts of the app.
#[doc(hidden)]
pub mod made_up {
    use super::*;

    /// port: such as "usb1/1-4" for a stick, or "ata1" for a built-in drive. parts: how many.
    pub fn drive(pc: &Pc, name: &str, port: &str, blocks: u64, parts: usize) -> PathBuf {
        let minor = 16 * name.bytes().last().unwrap_or(b'a').saturating_sub(b'a') as usize;
        let way = format!("devices/pci0000:00/{port}/host6/target6:0:0/6:0:0:0/block/{name}");
        let put = |file: &str, text: String| drop(pc.put(&format!("/sys/{way}/{file}"), text));
        put("size", format!("{blocks}\n"));
        put("dev", format!("8:{minor}\n"));
        put("ro", "0\n".into());
        put("removable", "1\n".into());
        put("diskseq", format!("{}\n", minor + 9));
        put("device/vendor", "SanDisk \n".into());
        put("device/model", "Ultra Fit       \n".into());
        for part in 1..=parts {
            put(&format!("{name}{part}/partition"), format!("{part}\n"));
            put(&format!("{name}{part}/dev"), format!("8:{}\n", minor + part));
        }
        fs::create_dir_all(pc.path("/sys/block")).unwrap();
        let link = pc.path(format!("/sys/block/{name}"));
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(format!("../{way}"), link).unwrap();
        pc.path(format!("/sys/{way}"))
    }

    pub fn mounts(pc: &Pc, more: &[(&str, &str, &str)]) {
        let mut table = String::from("22 1 8:1 / / rw - ext4 /dev/sda1 rw\n");
        for (n, (number, source, place)) in more.iter().enumerate() {
            table += &format!("{} 22 {number} / {place} rw - vfat {source} rw\n", 40 + n);
        }
        pc.put("/proc/self/mountinfo", table);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCKS: u64 = 60_062_500;

    fn pc() -> (tempfile::TempDir, Pc) {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        made_up::drive(&pc, "sda", "ata1", 4 * BLOCKS, 3);
        made_up::drive(&pc, "sdb", "usb1/1-4/1-4:1.0", BLOCKS, 2);
        made_up::mounts(&pc, &[]);
        (top, pc)
    }

    #[test]
    fn only_what_is_plugged_in() {
        let (_top, pc) = pc();
        let found = all(&pc);
        assert_eq!(found.len(), 1, "{found:?}");
        let stick = &found[0];
        assert_eq!(
            (stick.name.as_str(), stick.size, stick.about.as_str(), stick.number.as_str()),
            ("sdb", BLOCKS * 512, "SanDisk Ultra Fit", "8:16")
        );
        assert!(stick.no.is_none() && stick.places.is_empty());
        for name in ["sda", "sdc", "", ".", "..", "../sdb", "sdb/sdb1", "sdb1"] {
            assert_eq!(one(&pc, name), None, "{name}");
        }
        // a reader without a card, and a drive in a USB port that is part of the PC
        made_up::drive(&pc, "sdc", "usb1/1-5/1-5:1.0", 0, 0);
        let built_in = made_up::drive(&pc, "sdd", "usb1/1-6/1-6:1.0", BLOCKS, 1);
        pc.put("/sys/devices/pci0000:00/usb1/1-6/removable", "fixed\n");
        fs::write(built_in.join("removable"), "0\n").unwrap();
        assert_eq!(all(&pc).len(), 1);
        fs::write(built_in.join("removable"), "1\n").unwrap(); // the slot for cards
        assert_eq!(all(&pc).len(), 2);
    }

    #[test]
    fn a_memory_card_but_not_the_memory_on_the_mainboard() {
        let (_top, pc) = pc();
        for (name, kind) in [("mmcblk0", "MMC\n"), ("mmcblk1", "SD\n")] {
            made_up::drive(&pc, name, "mmc", BLOCKS, 0);
            fs::write(pc.path(format!("/sys/block/{name}/device/type")), kind).unwrap();
        }
        assert_eq!(all(&pc).into_iter().map(|s| s.name).collect::<Vec<_>>(), ["mmcblk1", "sdb"]);
    }

    #[test]
    fn what_the_system_uses_is_never_written_to() {
        let (_top, pc) = pc();
        let no = || one(&pc, "sdb").unwrap().no;
        // on places for what comes and goes, it can be unmounted
        made_up::mounts(&pc, &[("8:17", "/dev/sdb1", "/run/media/alex/A"), ("0:44", "/dev/sdb2", "/run/media/alex/A/inside")]);
        let stick = one(&pc, "sdb").unwrap();
        assert_eq!((stick.no, stick.places), (None, vec!["/run/media/alex/A/inside".into(), "/run/media/alex/A".into()]));
        for (number, source, place) in
            [("8:17", "/dev/root", "/boot"), ("0:44", "/dev/sdb2", "/"), ("8:16", "/dev/sdb", "/mnt"), ("8:18", "x", "/media/")]
        {
            made_up::mounts(&pc, &[("8:17", "/dev/sdb1", "/run/media/alex/A"), (number, source, place)]);
            assert!(matches!(no(), Some(No::Used(_))), "{place}");
        }
        made_up::mounts(&pc, &[]);
        assert_eq!(no(), None);
        pc.put("/proc/swaps", "Filename Type Size Used Priority\n/dev/sdb2 partition 1 0 -2\n");
        assert_eq!(no(), Some(No::Swap));
        pc.put("/proc/swaps", "Filename Type Size Used Priority\n/dev/sda2 partition 1 0 -2\n");
        assert_eq!(no(), None);
        let holder = pc.path("/sys/block/sdb/sdb2/holders/dm-0");
        fs::create_dir_all(&holder).unwrap();
        assert_eq!(no(), Some(No::Held("dm-0".into())));
        fs::remove_dir(&holder).unwrap();
        for part in ["sdb1", "sdc1"] {
            fs::create_dir_all(pc.path(format!("/sys/fs/btrfs/abc/devices/{part}"))).unwrap();
        }
        assert_eq!(no(), Some(No::Held("btrfs".into())));
        fs::remove_dir(pc.path("/sys/fs/btrfs/abc/devices/sdc1")).unwrap();
        assert_eq!(no(), None);
    }

    #[test]
    fn what_the_pc_mounts_at_its_start_belongs_to_it() {
        let (_top, pc) = pc();
        let no = || one(&pc, "sdb").unwrap().no;
        for (folder, name) in [("by-uuid", "12-34"), ("by-label", "BACKUP")] {
            fs::create_dir_all(pc.path(format!("/dev/disk/{folder}"))).unwrap();
            std::os::unix::fs::symlink("../../sdb1", pc.path(format!("/dev/disk/{folder}/{name}"))).unwrap();
        }
        pc.put("/etc/fstab", "# UUID=12-34 /old ext4\nUUID=99 / ext4 defaults 0 1\ntmpfs /tmp tmpfs\n");
        assert_eq!(no(), None);
        for line in
            ["UUID=12-34 /mnt/backup ext4 nofail", "LABEL=\"BACKUP\" /mnt/backup ext4", "/dev/sdb2 /srv ext4", "/dev/disk/by-uuid/12-34 /x ext4"]
        {
            pc.put("/etc/fstab", line);
            assert_eq!(no(), Some(No::AtStart("/etc/fstab")), "{line}");
        }
        pc.put("/etc/fstab", "");
        pc.put("/etc/crypttab", "vault UUID=12-34 none\n");
        assert_eq!(no(), Some(No::AtStart("/etc/crypttab")));
        pc.put("/etc/crypttab", "");
        pc.put("/sys/block/sdb/ro", "1\n");
        assert_eq!(no(), Some(No::ReadOnly));
    }

    #[test]
    fn a_name_with_a_blank() {
        let (_top, pc) = pc();
        fs::create_dir_all(pc.path("/dev/disk/by-label")).unwrap();
        std::os::unix::fs::symlink("../../sdb1", pc.path("/dev/disk/by-label/My\\x20Disk\\x2f1")).unwrap();
        for line in ["LABEL=My\\040Disk/1 /mnt/backup ext4", "/dev/disk/by-label/My\\134x20Disk\\134x2f1 /mnt/backup ext4"] {
            pc.put("/etc/fstab", line);
            assert_eq!(one(&pc, "sdb").unwrap().no, Some(No::AtStart("/etc/fstab")), "{line}");
        }
    }

    #[test]
    fn a_drive_for_discs_is_no_stick() {
        let (_top, pc) = pc();
        made_up::drive(&pc, "sr0", "usb1/1-5/1-5:1.0", 2_097_151, 0);
        assert_eq!((one(&pc, "sr0"), all(&pc).len()), (None, 1));
    }

    #[test]
    fn what_is_on_a_part_that_is_not_mounted() {
        let (_top, pc) = pc();
        pc.put("/etc/passwd", "alex:x:1000:1000::/home/alex:/bin/sh\n");
        let udev = |number: &str, text: &str| drop(pc.put(&format!("/run/udev/data/b{number}"), text));
        let could = |path: &str| {
            let path = Path::new(path);
            is_away(&pc, path) && one(&pc, "sdb").unwrap().could_have(&pc, path)
        };
        udev("8:17", "E:ID_FS_LABEL=My_Disk\nE:ID_FS_UUID=12-34\nE:ID_FS_TYPE=vfat\nE:ID_FS_USAGE=filesystem\n");
        udev("8:18", "E:ID_FS_TYPE=swap\nE:ID_FS_USAGE=other\n");
        assert_eq!(one(&pc, "sdb").unwrap().shut.len(), 1);
        for (path, yes) in [
            ("/run/media/alex/My Disk/photos", true),
            ("/run/media/alex/My Disk1", true),
            ("/media/alex/12-34/a", true),
            ("/media/12-34/a", true), // mounted by hand, so it could be anything
            ("/run/media/alex/My Disk too/photos", false),
            ("/run/media/alex/OTHER", false),
            ("/mnt/backup/a", true),
            ("/mnt", false),
            ("/home/alex/Documents", false),
        ] {
            assert_eq!(could(path), yes, "{path}");
        }
        // it is on this PC's own disk, or its drive is there
        pc.put("/mnt/backup/a/one", "x");
        assert!(!could("/mnt/backup/a"));
        fs::create_dir_all(pc.path("/mnt/empty")).unwrap();
        assert!(could("/mnt/empty"));
        made_up::mounts(&pc, &[("8:33", "/dev/sdc1", "/mnt/empty")]);
        assert!(!could("/mnt/empty/a"));
        // all of it is mounted
        made_up::mounts(&pc, &[("8:17", "/dev/sdb1", "/run/media/alex/My Disk1")]);
        assert!(one(&pc, "sdb").unwrap().shut.is_empty() && !could("/run/media/alex/My Disk/photos"));
        made_up::mounts(&pc, &[]);
        // encrypted, unknown, and one that was made from an image
        udev("8:17", "E:ID_FS_UUID=12-34\nE:ID_FS_TYPE=crypto_LUKS\nE:ID_FS_USAGE=crypto\n");
        assert!(could("/run/media/alex/OTHER"));
        fs::remove_file(pc.path("/run/udev/data/b8:17")).unwrap();
        assert!(could("/run/media/alex/OTHER"));
        udev("8:17", "E:ID_FS_LABEL=Fedora\nE:ID_FS_TYPE=iso9660\nE:ID_FS_USAGE=filesystem\n");
        assert!(!could("/run/media/alex/Fedora") && !could("/mnt/a"));
    }

    #[test]
    fn each_time_it_is_plugged_in_it_has_another_mark() {
        let (_top, pc) = pc();
        let mark = || one(&pc, "sdb").unwrap().mark;
        let first = mark();
        assert!(first == mark() && !first.contains(char::is_whitespace));
        pc.put("/sys/block/sdb/diskseq", "77\n");
        let second = mark();
        made_up::drive(&pc, "sdb", "usb1/1-9/1-9:1.0", BLOCKS, 2);
        assert!(first != second && ![first, second].contains(&mark()));
    }
}
