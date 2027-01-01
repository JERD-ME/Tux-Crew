// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The file /etc/fstab, which says what is mounted at each start of the PC: its lines, which of them can be changed here, and what a new one must be
//! like. The lines of the system itself are never touched, and all others stay as they are, letter for letter.

use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use crate::pc::Pc;
use crate::text::bytes_without_escapes;

pub const FILE: &str = "/etc/fstab";
/// The action of the admin helper.
pub const ACTION: &str = "fstab";
/// What stands before a line that was turned off here.
const OFF: &str = "# Turned off by Tux Crew: ";

/// Below these, a new line can mount something. Some systems keep them below /var, with only links in their usual places.
pub const TOPS: [&str; 5] = ["/mnt", "/media", "/srv", "/var/mnt", "/var/srv"];
/// These, and all that is in them, belong to the system.
const SYSTEM: [&str; 27] = [
    "afs",
    "bin",
    "boot",
    "dev",
    "efi",
    "esp",
    "etc",
    "gnu",
    "lib",
    "lib32",
    "lib64",
    "libx32",
    "lost+found",
    "nix",
    "opt",
    "ostree",
    "proc",
    "root",
    "run",
    "sbin",
    "snap",
    "swap",
    "sys",
    "sysroot",
    "tmp",
    "usr",
    "var",
];

/// The kinds of file systems that a new line can have.
pub const KINDS: [&str; 13] = ["ext4", "ext3", "ext2", "btrfs", "xfs", "f2fs", "bcachefs", "jfs", "vfat", "exfat", "ntfs3", "ntfs-3g", "hfsplus"];
/// So the PC starts without it when it isn't there, and doesn't wait for long.
pub const SAFE: &str = "nofail,x-systemd.device-timeout=10s";
/// With one of these, the start of the PC would need it after all.
const NEEDED: [&str; 4] = ["x-systemd.required-by", "x-systemd.wanted-by", "x-systemd.before", "x-initrd.mount"];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Line {
    /// As it stands in the file.
    pub text: String,
    /// It counts. Otherwise it was turned off here.
    pub on: bool,
    /// Such as "UUID=1234-ABCD".
    pub what: String,
    pub place: String,
    pub kind: String,
    pub options: String,
}

/// A blank and the like have to be written as numbers.
fn escaped(text: &str) -> String {
    let one = |c: char| match c {
        ' ' => "\\040".into(),
        '\t' => "\\011".into(),
        '\n' => "\\012".into(),
        '\\' => "\\134".into(),
        c => String::from(c),
    };
    text.chars().map(one).collect()
}

/// None: it is empty, a remark, or it can't be understood.
fn line(text: &str) -> Option<Line> {
    let (on, inner) = match text.strip_prefix(OFF) {
        Some(inner) => (false, inner),
        None => (true, text),
    };
    let words: Vec<&str> = inner.split_whitespace().collect();
    let [what, place, kind, rest @ ..] = &words[..] else { return None };
    if what.starts_with('#') {
        return None;
    }
    let plain = |word: &str| String::from_utf8_lossy(&bytes_without_escapes(word.as_bytes())).into_owned();
    let options = rest.first().map_or("defaults".into(), |word| plain(word));
    let mut place = plain(place);
    while place.len() > 1 && place.ends_with('/') {
        place.pop(); // it is the same folder without it
    }
    Some(Line { text: text.into(), on, what: plain(what), place, kind: plain(kind), options })
}

pub fn read(text: &str) -> Vec<Line> {
    text.lines().filter_map(line).collect()
}

/// Can the system do without this one? all: the lines of the file. A line that the start needs can lie on this one, such as a folder of it that is /home.
pub fn is_extra(one: &Line, all: &[Line]) -> bool {
    let is_on_it = |path: &str| Path::new(path).starts_with(&one.place);
    let lies_on_it = |other: &Line| is_on_it(&other.what) || is_on_it(&other.place) || other.options.split([',', '=', ':']).any(is_on_it);
    let is_needed = |other: &&Line| other.on && other.text != one.text && !(other.is_extra() && other.is_safe());
    one.is_extra() && !all.iter().filter(is_needed).any(lies_on_it)
}

/// Does it have the key file of an encrypted drive, or such a drive in a file? The PC opens those at its start.
pub fn has_a_key(pc: &Pc, one: &Line) -> bool {
    let text = pc.read("/etc/crypttab").unwrap_or_default();
    let words = text.lines().filter(|line| !line.trim_start().starts_with('#')).flat_map(|line| line.split_whitespace().skip(1).take(2));
    words.into_iter().any(|word| Path::new(&String::from_utf8_lossy(&bytes_without_escapes(word.as_bytes())).into_owned()).starts_with(&one.place))
}

/// The same text, without the passwords that some lines for network drives have.
pub fn shown(text: &str) -> String {
    let mut parts = vec![];
    for part in text.split_inclusive([',', ' ', '\t']) {
        let end = part.len() - part.trim_end_matches([',', ' ', '\t']).len();
        match part.split_once('=') {
            Some((key @ ("password" | "password2" | "pass" | "passwd" | "secret"), _)) => parts.push(format!("{key}=…{}", &part[part.len() - end..])),
            _ => parts.push(part.to_string()),
        }
    }
    parts.concat()
}

pub fn of(pc: &Pc) -> Vec<Line> {
    read(&pc.read(FILE).unwrap_or_default())
}

/// The path without anything that would lead elsewhere.
fn is_plain(path: &str) -> bool {
    let parts = Path::new(path).components().skip(1).all(|part| matches!(part, Component::Normal(_)));
    path.starts_with('/') && parts && !path.contains("//") && !path.ends_with('/') && !path.contains(char::is_control) && path.len() < 250
}

/// Can something new be mounted there?
pub fn is_place(path: &str) -> bool {
    is_plain(path) && !path.contains("/./") && !path.ends_with("/.") && TOPS.iter().any(|top| path.starts_with(&format!("{top}/")))
}

/// Can root mount something there? mount goes through links, so none of the folders above it may be one, or belong to somebody who could make one
/// of it, as in the home folder of a user.
pub fn is_safe_place(pc: &Pc, path: &str) -> bool {
    let root = if pc.made_up() { nix::unistd::geteuid().as_raw() } else { 0 };
    Path::new(path).ancestors().skip(1).all(|folder| match pc.path(folder).symlink_metadata() {
        Ok(about) => about.is_dir() && about.uid() == root && about.mode() & 0o022 == 0,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    })
}

impl Line {
    /// Is it none of the system's own folders? See `is_extra` for the other lines that may need it.
    fn is_extra(&self) -> bool {
        let mut parts = self.place.split('/').skip(1);
        let first = parts.next().unwrap_or_default();
        let known = match first {
            "" => true,
            "home" => parts.count() < 2, // the folder of a user, but not one in there
            "var" => !["/var/mnt/", "/var/srv/"].iter().any(|top| self.place.starts_with(top)),
            "run" => !self.place.starts_with("/run/media/"),
            other => SYSTEM.contains(&other) || other.starts_with('.'),
        };
        let within = |name: &str| self.has(name) || self.options.split(',').any(|o| o.split_once('=').is_some_and(|(key, _)| key == name));
        self.place.starts_with('/') && !known && self.kind != "swap" && !NEEDED.iter().any(|name| within(name))
    }

    pub fn has(&self, option: &str) -> bool {
        self.options.split(',').any(|one| one == option)
    }

    /// Of two words that mean the opposite, the last one counts.
    fn ends_with(&self, one: &str, other: &str) -> bool {
        self.options.split(',').rfind(|option| [one, other].contains(option)) == Some(one)
    }

    /// The PC starts without it, too.
    pub fn is_safe(&self) -> bool {
        self.ends_with("nofail", "fail") || self.is_by_hand()
    }

    /// It is only mounted when somebody asks for it.
    pub fn is_by_hand(&self) -> bool {
        self.ends_with("noauto", "auto")
    }

    /// Why this can't be a line that is written here. None: it can. old: the line that it replaces.
    pub fn wrong(&self, old: Option<&Line>) -> Option<Wrong> {
        let same = |of: fn(&Line) -> &String| old.is_some_and(|old| of(old) == of(self));
        let is_id = |id: &str| (4..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        let fine = |c: char| c.is_alphanumeric() || "-_.,=:/@+%~\"\\ ".contains(c);
        let options: Vec<&str> = self.options.split(',').map(|one| one.split('=').next().unwrap_or(one)).collect();
        if !same(|line| &line.place) && !is_place(&self.place) {
            return Some(Wrong::Place);
        }
        if !same(|line| &line.what) && !self.what.strip_prefix("UUID=").is_some_and(is_id) {
            return Some(Wrong::What);
        }
        if !same(|line| &line.kind) && !KINDS.contains(&self.kind.as_str()) {
            return Some(Wrong::Kind);
        }
        if options.iter().any(|one| one.is_empty()) || !self.options.chars().all(fine) || self.options.len() > 500 {
            return Some(Wrong::Options);
        }
        if !self.is_safe() || NEEDED.iter().any(|name| options.contains(name)) {
            return Some(Wrong::Needed);
        }
        None
    }

    /// As it is written into the file. What is ext4 and its like is checked at the start after the system's own drive, the others check themselves.
    pub fn written(&self) -> String {
        let pass = if self.kind.starts_with("ext") { 2 } else { 0 };
        let words = [&self.what, &self.place, &self.kind, &self.options].map(|word| escaped(word));
        format!("{} 0 {pass}", words.join(" "))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wrong {
    Place,
    What,
    Kind,
    Options,
    /// The PC wouldn't start without it.
    Needed,
}

/// What becomes of a line.
pub enum Change<'a> {
    Off,
    On,
    Remove,
    Into(&'a Line),
}

/// The whole file with one more line at its end.
pub fn with(text: &str, new: &Line) -> String {
    let end = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    format!("{text}{end}{}\n", new.written())
}

/// The whole file with another line in the place of this one. None: it isn't in there, or not in this state.
pub fn changed(text: &str, old: &str, change: &Change) -> Option<String> {
    let found = line(old)?;
    let mut new = match change {
        Change::Off => found.on.then(|| Some(format!("{OFF}{old}")))?,
        Change::On => Some(old.strip_prefix(OFF)?.to_string()),
        Change::Remove => None,
        Change::Into(new) => Some(new.written()),
    };
    let mut all: Vec<&str> = text.split('\n').collect();
    let place = all.iter().position(|one| one.trim_end_matches('\r') == old)?;
    match &mut new {
        Some(new) => {
            new.push_str(if all[place].ends_with('\r') { "\r" } else { "" });
            all[place] = new;
        }
        None => drop(all.remove(place)),
    }
    Some(all.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# by the installer\nUUID=1 / btrfs subvol=root 0 0\nUUID=2\t/boot/efi vfat umask=0077 0 2\n\nLABEL=\"My\\040Disk\" /mnt/my\\040disk ext4 nofail,noatime 0 2\nbad\n/swapfile none swap sw 0 0\nserver:/x /data nfs";

    fn new(place: &str, options: &str) -> Line {
        Line { what: "UUID=12-ab".into(), place: place.into(), kind: "ext4".into(), options: options.into(), ..Line::default() }
    }

    #[test]
    fn what_stands_in_it() {
        let all = read(TEXT);
        assert_eq!(
            all.iter().map(|l| (l.place.as_str(), is_extra(l, &all))).collect::<Vec<_>>(),
            [("/", false), ("/boot/efi", false), ("/mnt/my disk", true), ("none", false), ("/data", true)]
        );
        assert_eq!(
            (all[2].what.as_str(), all[2].is_safe(), all[4].options.as_str(), all[4].is_safe()),
            ("LABEL=\"My Disk\"", true, "defaults", false)
        );
        for (place, extra) in [
            ("/home", false),
            ("/home/alex", false),
            ("/home/alex/Games", true),
            ("/var", false),
            ("/var/log", false),
            ("/var/mnt/a", true),
            ("/run/media/alex/x", true),
            ("/run/x", false),
            ("/usr/local", false),
            ("/opt/games", false),
            ("/.snapshots", false),
            ("/srv", true),
            ("/games", true),
            ("/swap", false),
            ("swap", false),
        ] {
            assert_eq!(Line { place: place.into(), ..Line::default() }.is_extra(), extra, "{place}");
        }
        assert!(!new("/data", "x-initrd.mount").is_extra() && !new("/data", "nofail,x-systemd.required-by=x.service").is_extra());
        assert!(!Line { kind: "swap".into(), ..new("/data", "") }.is_extra());
    }

    /// It is the same folder without the slash at its end, and that is how everybody else names it.
    #[test]
    fn a_slash_at_the_end() {
        let all = read("UUID=1 / ext4 defaults 0 1\nUUID=2 /home/alex/ ext4 defaults 0 2\nUUID=3 /mnt/x// ext4 nofail 0 2\n");
        assert_eq!(all.iter().map(|line| line.place.as_str()).collect::<Vec<_>>(), ["/", "/home/alex", "/mnt/x"]);
        assert!(all[2].text.contains(" /mnt/x// "), "the line itself stays as it is");
        let all = read("UUID=1 / ext4 defaults 0 1\nUUID=2 /home/ ext4 defaults 0 2\n");
        assert!(!is_extra(&all[1], &all), "the system needs this one");
    }

    #[test]
    fn where_root_can_mount() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        for folder in ["/mnt", "/home/alex", "/var/mnt"] {
            std::fs::create_dir_all(pc.path(folder)).unwrap();
        }
        symlink("var/mnt", pc.path("/media")).unwrap();
        std::fs::set_permissions(pc.path("/home/alex"), std::fs::Permissions::from_mode(0o775)).unwrap();
        for (place, yes) in [("/mnt/x", true), ("/mnt/new/x", true), ("/home/alex", true), ("/home/alex/x", false), ("/media/x", false)] {
            assert_eq!(is_safe_place(&pc, place), yes, "{place}");
        }
    }

    #[test]
    fn what_opens_an_encrypted_drive() {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        let has = |place: &str| has_a_key(&pc, &new(place, "nofail"));
        assert!(!has("/mnt/keys"));
        pc.put("/etc/crypttab", "# x /mnt/remark/a\nhome UUID=1 /mnt/keys/home.key luks\nvault /data/vault.img none\n");
        assert_eq!((has("/mnt/keys"), has("/data"), has("/mnt/key"), has("/mnt/remark")), (true, true, false, false));
    }

    #[test]
    fn what_another_line_needs() {
        let is_extra_with = |other: &str| {
            let all = read(&format!("UUID=1 /data ext4 defaults 0 2\n{other}\n"));
            is_extra(&all[0], &all)
        };
        for other in [
            "/data/home /home none bind 0 0",
            "/data/swapfile none swap sw 0 0",
            "/data/x /mnt/x none bind",
            "overlay /opt/x overlay lowerdir=/data/a:/b,nofail",
            "UUID=2 /data/x ext4",
        ] {
            assert!(!is_extra_with(other), "{other}");
        }
        for other in ["/data/x /mnt/x none bind,nofail", "UUID=2 /data2 ext4", "/data2/home /home none bind", "# /data/home /home none bind"] {
            assert!(is_extra_with(other), "{other}");
        }
        let words = |options: &str| new("/mnt/a", options);
        assert!(words("nofail").is_safe() && words("auto,noauto").is_safe());
        assert!(!words("noauto,auto").is_safe() && !words("nofail,fail").is_safe());
    }

    #[test]
    fn passwords_are_not_shown() {
        let line = "//nas/x /mnt/nas cifs username=me,password=a=b,uid=1000 0 0";
        assert_eq!(shown(line), "//nas/x /mnt/nas cifs username=me,password=…,uid=1000 0 0");
        assert_eq!(
            shown("ceph /mnt/c ceph name=me,secret=AQ==,_netdev,secretfile=/etc/x 0 0"),
            "ceph /mnt/c ceph name=me,secret=…,_netdev,secretfile=/etc/x 0 0"
        );
        assert_eq!((shown("cifs, pass=x"), shown("password=x"), shown("a,b\tc")), ("cifs, pass=…".into(), "password=…".into(), "a,b\tc".into()));
    }

    #[test]
    fn a_new_one_and_what_it_must_be_like() {
        let good = new("/mnt/My games", SAFE);
        assert_eq!((good.wrong(None), good.written()), (None, "UUID=12-ab /mnt/My\\040games ext4 nofail,x-systemd.device-timeout=10s 0 2".into()));
        assert_eq!(with("a", &good), format!("a\n{}\n", good.written()));
        assert_eq!(read(&with(TEXT, &good)).last().unwrap(), &Line { text: good.written(), on: true, ..good.clone() });
        for (line, wrong) in [
            (new("/mnt", SAFE), Wrong::Place),
            (new("/mnt/", SAFE), Wrong::Place),
            (new("/mnt/../etc", SAFE), Wrong::Place),
            (new("/mnt/a/../../etc", SAFE), Wrong::Place),
            (new("/mnt/a//b", SAFE), Wrong::Place),
            (new("/mnt/a\nb", SAFE), Wrong::Place),
            (new("/etc/x", SAFE), Wrong::Place),
            (new("mnt/x", SAFE), Wrong::Place),
            (Line { what: "/dev/sdb1".into(), ..good.clone() }, Wrong::What),
            (Line { what: "UUID=../x".into(), ..good.clone() }, Wrong::What),
            (Line { kind: "swap".into(), ..good.clone() }, Wrong::Kind),
            (new("/mnt/a", "nofail,,ro"), Wrong::Options),
            (new("/mnt/a", "nofail\t#"), Wrong::Options),
            (new("/mnt/a", ""), Wrong::Options),
            (new("/mnt/a", "defaults"), Wrong::Needed),
            (new("/mnt/a", "nofail,x-systemd.before=local-fs.target"), Wrong::Needed),
        ] {
            assert_eq!(line.wrong(None), Some(wrong), "{line:?}");
        }
        // what stays the same doesn't have to be one of ours
        let old = Line { what: "server:/x".into(), kind: "nfs".into(), ..new("/data", "defaults") };
        let next = Line { options: "ro,nofail".into(), ..old.clone() };
        assert_eq!((next.wrong(Some(&old)), next.wrong(None)), (None, Some(Wrong::Place)));
    }

    #[test]
    fn all_other_lines_stay_as_they_are() {
        let old = "LABEL=\"My\\040Disk\" /mnt/my\\040disk ext4 nofail,noatime 0 2";
        let off = changed(TEXT, old, &Change::Off).unwrap();
        assert_eq!(off, TEXT.replace(old, &format!("{OFF}{old}")));
        let line = read(&off).into_iter().find(|l| !l.on).unwrap();
        assert_eq!((line.place.as_str(), line.is_extra(), read(&off).len()), ("/mnt/my disk", true, 5));
        // from another system, with its own ends of lines
        let other = TEXT.replace('\n', "\r\n");
        assert_eq!(changed(&other, old, &Change::Off), Some(other.replace(old, &format!("{OFF}{old}"))));
        assert_eq!(changed(&off, &line.text, &Change::On).as_deref(), Some(TEXT));
        assert_eq!(changed(&off, &line.text, &Change::Remove), Some(TEXT.replace(&format!("{old}\n"), "")));
        let next = new("/mnt/x", SAFE);
        assert_eq!(changed(TEXT, old, &Change::Into(&next)), Some(TEXT.replace(old, &next.written())));
        assert!(changed(TEXT, old, &Change::On).is_none() && changed(&off, &line.text, &Change::Off).is_none());
        assert!(changed(TEXT, "UUID=9 /x ext4 defaults", &Change::Off).is_none() && changed(TEXT, "bad", &Change::Remove).is_none());
    }
}
