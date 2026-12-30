// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Setting the whole system back to a restore point: where that is offered, and how far it is. Only for the way in which Fedora's installer lays out
//! the disk, because only that was tried with real starts: the system in a btrfs part of its own, /home in another one, and /boot apart from both.
//!
//! The system that is running isn't touched. The restore point is put next to it, and then the two change their names. The next start takes the
//! one with the usual name. The other one stays, with an entry of its own in the menu at the start, until the user deletes it.

use std::path::PathBuf;

use crate::files::{Mount, mount_table};
use crate::pc::Pc;

/// In each of the two systems: what the other one is called and how it came about. Everybody may read it.
pub const MARK: &str = "/.tux-crew/before";
/// Between the usual name of the system's part and the time, in the name of the one that is kept.
const BEFORE: &str = ".before-";

/// Why it isn't offered here.
#[derive(Debug, Clone, PartialEq)]
pub enum Not {
    /// The system is replaced as a whole, and keeps its version from before itself.
    Image,
    /// The system isn't in a btrfs part of its own that the disk has at its top.
    Part,
    /// It is started or mounted in another way than by the name of its part.
    Name,
    /// The own files are in the same part, and would go back, too.
    Home,
    /// The kernels aren't in a place of their own with a menu of single files, as Fedora has them.
    Boot,
    /// Something that has to fit the rest of the system is kept apart, and would stay as it is.
    Apart(PathBuf),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// The usual name of the system's part, such as "root".
    pub part: String,
    /// Such as "/dev/nvme0n1p3".
    pub device: PathBuf,
}

/// The row that counts for a place: the last one is mounted over the others.
fn mounted<'a>(table: &'a [Mount], place: &str) -> Option<&'a Mount> {
    table.iter().rfind(|m| m.place.as_os_str() == place)
}

/// The name of the part that runs, if it is at the top of a btrfs disk and has a harmless name.
fn running(table: &[Mount]) -> Option<(String, PathBuf)> {
    let root = mounted(table, "/").filter(|m| m.kind == "btrfs")?;
    let name = root.root.to_str()?.strip_prefix('/')?;
    let harmless = |c: char| c.is_ascii_alphanumeric() || "@._-".contains(c);
    (!name.is_empty() && !name.starts_with(['.', '-']) && name.chars().all(harmless)).then(|| (name.to_string(), root.source.clone()))
}

/// Do these mount options name this part, and nothing else that could decide?
fn names(options: &str, part: &str) -> bool {
    let mut parts = options.split(',').filter_map(|o| o.strip_prefix("subvol="));
    let one = parts.next().is_some_and(|name| name.strip_prefix('/').unwrap_or(name) == part);
    one && parts.next().is_none() && !options.contains("subvolid=")
}

/// Is the system's part mounted by this name, according to the words that the kernel was started with? Some have the same word twice.
pub fn started_as(words: &str, part: &str) -> bool {
    let flags: Vec<&str> = words.split_whitespace().filter_map(|w| w.strip_prefix("rootflags=")).collect();
    !flags.is_empty() && flags.iter().all(|options| names(options, part))
}

pub fn in_fstab(text: &str, part: &str) -> bool {
    let rows = text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>());
    let mut roots = rows.filter(|row| row.get(1) == Some(&"/") && !row[0].starts_with('#'));
    roots.next().is_some_and(|row| row.get(2) == Some(&"btrfs") && row.get(3).is_some_and(|o| names(o, part))) && roots.next().is_none()
}

/// Was the running system started by the name of one that is kept, which isn't its name any more?
pub fn has_a_new_name(pc: &Pc) -> bool {
    let name = running(&mount_table(pc)).map(|(name, _)| name).unwrap_or_default();
    let words = pc.read("/proc/cmdline").unwrap_or_default();
    let flags = words.split_whitespace().filter_map(|word| word.strip_prefix("rootflags=")).flat_map(|options| options.split(','));
    let mut parts = flags.filter_map(|option| option.strip_prefix("subvol=")).map(|part| part.strip_prefix('/').unwrap_or(part));
    parts.any(|part| usual_name(part).is_some() && part != name)
}

/// Would this stay as it is, although it has to fit the rest of the system?
fn has_to_fit(place: &std::path::Path) -> bool {
    let whole = ["/var", "/var/lib", "/var/lib/rpm", "/var/lib/dnf"];
    whole.iter().any(|p| place.as_os_str() == *p) || place.starts_with("/etc") || place.starts_with("/usr") && !place.starts_with("/usr/local")
}

/// Can the whole system go back here? What only root can see is checked once more by the admin helper.
pub fn layout(pc: &Pc) -> Result<Layout, Not> {
    if pc.exists("/run/ostree-booted") {
        return Err(Not::Image);
    }
    let table = mount_table(pc);
    let (part, device) = running(&table).ok_or(Not::Part)?;
    if let Some(m) = table.iter().find(|m| has_to_fit(&m.place)) {
        return Err(Not::Apart(m.place.clone()));
    }
    let own = |place: &str| mounted(&table, place).is_some();
    if !own("/home") || !pc.home.starts_with(pc.path("/home")) && !pc.home.starts_with("/home") && pc.home.as_os_str() != "/root" {
        return Err(Not::Home);
    }
    if !own("/boot") || !["/boot/loader/entries", "/boot/grub2"].iter().all(|folder| pc.path(folder).is_dir()) {
        return Err(Not::Boot);
    }
    let read = |file: &str| pc.read(file).unwrap_or_default();
    if !started_as(&read("/proc/cmdline"), &part) || !in_fstab(&read("/etc/fstab"), &part) {
        return Err(Not::Name);
    }
    Ok(Layout { part, device })
}

/// What `MARK` says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mark {
    /// The name of the other system's part while this one has the usual name, or of this one while the other has it.
    pub kept: String,
    /// The restore point that one of the two came from.
    pub point: String,
    /// When the names changed, in seconds since 1970.
    pub at: i64,
    /// The same for the change before that one, which counts again when this one is called off.
    pub was: i64,
    /// Which start of the PC that was in.
    pub boot: String,
    /// The one that came from the restore point was never started.
    pub fresh: bool,
    /// The one with the usual name is the one that came from the restore point.
    pub back: bool,
    /// The entry of the start menu that was the default for the system that is kept.
    pub entry: String,
}

impl Mark {
    pub fn text(&self) -> String {
        let Mark { kept, point, at, was, boot, fresh, back, entry } = self;
        format!("kept={kept}\npoint={point}\nat={at}\nwas={was}\nboot={boot}\nfresh={}\nback={}\nentry={entry}\n", u8::from(*fresh), u8::from(*back))
    }

    /// None: that isn't one, so there is no other system.
    pub fn of(text: &str) -> Option<Mark> {
        let value = |name: &str| text.lines().find_map(|line| Some(line.strip_prefix(name)?.strip_prefix('=')?.trim().to_string()));
        let kept = value("kept").filter(|name| usual_name(name).is_some())?;
        let text = |name| value(name).unwrap_or_default();
        let is = |name| value(name).is_some_and(|v| v == "1");
        let [at, was] = ["at", "was"].map(|name| text(name).parse().unwrap_or(0));
        Some(Mark { kept, point: text("point"), at, was, boot: text("boot"), fresh: is("fresh"), back: is("back"), entry: text("entry") })
    }
}

/// The name for the system that is kept. stamp: such as 20261226-013000.
pub fn kept_name(part: &str, stamp: &str) -> String {
    format!("{part}{BEFORE}{stamp}")
}

/// The usual name in the name of one that is kept.
pub fn usual_name(name: &str) -> Option<&str> {
    let (part, stamp) = name.rsplit_once(BEFORE)?;
    let fine = stamp.len() == 15 && stamp.bytes().enumerate().all(|(n, b)| if n == 8 { b == b'-' } else { b.is_ascii_digit() });
    let harmless = |c: char| c.is_ascii_alphanumeric() || "@._-".contains(c);
    (fine && !part.is_empty() && !part.starts_with(['.', '-']) && part.chars().all(harmless)).then_some(part)
}

/// Changes with each start of the PC.
pub fn this_boot(pc: &Pc) -> String {
    pc.read("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// There is only one system.
    Plain,
    /// The names have changed, and the other system comes with the next start.
    Waiting(Mark),
    /// The one that is kept was started, for this one time.
    Inside(Mark),
    /// This is the usual one, and another one is kept.
    After(Mark),
}

pub fn state(pc: &Pc) -> State {
    let mark = pc.read(MARK).and_then(|text| Mark::of(&text));
    let name = running(&mount_table(pc)).map(|(name, _)| name).unwrap_or_default();
    match (usual_name(&name), mark) {
        (Some(_), Some(mark)) if mark.kept == name && !mark.boot.is_empty() && mark.boot == this_boot(pc) => State::Waiting(mark),
        (Some(_), mark) => State::Inside(Mark { kept: name, ..mark.unwrap_or_default() }),
        (None, Some(mark)) if usual_name(&mark.kept) == Some(&name) => State::After(mark),
        (None, _) => State::Plain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FSTAB: &str = "# made by the installer\nUUID=1 / btrfs subvol=root,compress=zstd:1 0 0\nUUID=2 /boot ext4 defaults 1 2\n\
        UUID=1 /home btrfs subvol=home,compress=zstd:1 0 0\n";
    const ROOT: &str = "43 1 0:33 /root / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,seclabel,subvolid=256,subvol=/root\n";
    const REST: &str = "56 43 0:33 /home /home rw - btrfs /dev/nvme0n1p3 rw,subvolid=257,subvol=/home\n57 43 253:2 / /boot rw - ext4 /dev/nvme0n1p2 rw\n\
        61 57 253:1 / /boot/efi rw - vfat /dev/nvme0n1p1 rw\n";

    struct Made(Pc, #[allow(dead_code, reason = "it is there until the end of the test")] tempfile::TempDir);

    /// A PC as Fedora's installer leaves it.
    fn fedora() -> Made {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/proc/self/mountinfo", format!("{ROOT}{REST}"));
        pc.put("/proc/cmdline", "BOOT_IMAGE=(hd0,gpt2)/vmlinuz-7.2.11 root=UUID=1 ro rootflags=subvol=root rhgb quiet\n");
        pc.put("/etc/fstab", FSTAB);
        pc.put("/proc/sys/kernel/random/boot_id", "b1\n");
        for folder in ["/boot/loader/entries", "/boot/grub2"] {
            std::fs::create_dir_all(pc.path(folder)).unwrap();
        }
        Made(pc, folder)
    }

    #[test]
    fn fedoras_layout_can_go_back() {
        let Made(pc, _folder) = fedora();
        assert_eq!(layout(&pc), Ok(Layout { part: "root".into(), device: "/dev/nvme0n1p3".into() }));
        assert_eq!(state(&pc), State::Plain);
    }

    #[test]
    fn every_other_one_says_why_not() {
        let changed = |file: &str, from: &str, to: &str| {
            let Made(pc, folder) = fedora();
            let text = pc.read(file).unwrap();
            assert!(text.contains(from), "{from}");
            pc.put(file, text.replace(from, to));
            (layout(&pc), folder).0
        };
        let table = "/proc/self/mountinfo";
        for (file, from, to, why) in [
            (table, "- btrfs /dev/nvme0n1p3 rw,seclabel", "- ext4 /dev/nvme0n1p3 rw", Not::Part),
            (table, "0:33 /root /", "0:33 / /", Not::Part),
            (table, "0:33 /root /", "0:33 /@/.snapshots/1/snapshot /", Not::Part),
            (table, "0:33 /home /home", "0:33 /home /data", Not::Home),
            (table, "/ /boot rw", "/ /start rw", Not::Boot),
            (table, "/ /boot/efi", "/ /usr/lib64", Not::Apart("/usr/lib64".into())),
            (table, "/ /boot/efi", "/ /var", Not::Apart("/var".into())),
            ("/proc/cmdline", " rootflags=subvol=root", "", Not::Name),
            ("/proc/cmdline", "subvol=root", "subvolid=256", Not::Name),
            ("/proc/cmdline", "subvol=root", "subvol=root,subvolid=256", Not::Name),
            ("/etc/fstab", "subvol=root,", "", Not::Name),
            ("/etc/fstab", "subvol=root,", "subvol=other,", Not::Name),
            ("/etc/fstab", "subvol=root,", "subvol=root,subvolid=256,", Not::Name),
        ] {
            assert_eq!(changed(file, from, to), Err(why), "{from} -> {to}");
        }
        // these may stay as they are
        for place in ["/usr/local", "/var/log", "/opt", "/srv", "/var/lib/libvirt/images"] {
            assert!(changed(table, "/ /boot/efi", &format!("/ {place}")).is_ok(), "{place}");
        }
        assert!(changed("/etc/fstab", "subvol=root,", "subvol=/root,").is_ok());
        assert!(changed("/proc/cmdline", "rhgb", "rootflags=subvol=root rhgb").is_ok());
        assert_eq!(changed("/proc/cmdline", "rhgb", "rootflags=subvol=other rhgb"), Err(Not::Name));
        let Made(pc, _folder) = fedora();
        std::fs::remove_dir(pc.path("/boot/loader/entries")).unwrap();
        assert_eq!(layout(&pc), Err(Not::Boot));
        pc.put("/run/ostree-booted", "");
        assert_eq!(layout(&pc), Err(Not::Image));
    }

    #[test]
    fn names_of_the_one_that_is_kept() {
        let name = kept_name("root", "20261226-013000");
        assert_eq!((name.as_str(), usual_name(&name)), ("root.before-20261226-013000", Some("root")));
        for wrong in
            ["root", "root.before-", "root.before-2026", "root.before-20261226x013000", ".before-20261226-013000", "a/b.before-20261226-013000"]
        {
            assert_eq!(usual_name(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn which_of_the_two_is_running() {
        let Made(pc, _folder) = fedora();
        let mark = Mark {
            kept: "root.before-20261226-013000".into(),
            point: "20261225-120000-auto".into(),
            at: 1_798_248_600,
            was: 1_798_000_000,
            boot: "b1".into(),
            fresh: true,
            back: true,
            entry: "abc-7.2.11".into(),
        };
        assert_eq!(Mark::of(&mark.text()), Some(mark.clone()));
        assert_eq!(Mark::of("kept=../x\n"), None);
        pc.put(MARK, mark.text());
        assert_eq!(state(&pc), State::After(mark.clone()));
        let kept = ROOT.replace("/root", "/root.before-20261226-013000");
        pc.put("/proc/self/mountinfo", format!("{kept}{REST}"));
        assert_eq!(state(&pc), State::Waiting(mark.clone()));
        pc.put("/proc/sys/kernel/random/boot_id", "b2\n");
        assert_eq!(state(&pc), State::Inside(mark.clone()));
        std::fs::remove_file(pc.path(MARK)).unwrap(); // cut off between the two names and the mark
        assert_eq!(state(&pc), State::Inside(Mark { kept: mark.kept, ..Mark::default() }));
        // a mark that came along in a restore point from another part of the disk
        pc.put("/proc/self/mountinfo", format!("{}{REST}", ROOT.replace("/root", "/other")));
        pc.put(MARK, "kept=root.before-20261226-013000\n");
        assert_eq!(state(&pc), State::Plain);
    }
}
