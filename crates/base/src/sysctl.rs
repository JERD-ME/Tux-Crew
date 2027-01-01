// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The settings of the running kernel: what they are now, which file sets them at each start, and which of them can be changed here. The window
//! shows what this says, and the admin helper goes by the same rules again.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::disk::names_in;
use crate::pc::Pc;

/// The first one counts when two hold a file with the same name.
const PLACES: [&str; 5] = [FOLDER, "/run/sysctl.d", "/usr/local/lib/sysctl.d", "/usr/lib/sysctl.d", "/lib/sysctl.d"];
pub const FOLDER: &str = "/etc/sysctl.d";
/// Ours. Its name comes after nearly all others, so it has the last word.
pub const FILE: &str = "99-tux-crew.conf";
/// What was changed only until the next start. Nothing outlasts that in there.
pub const FOR_NOW: &str = "/run/tux-crew-kernel";
/// Before a line of ours that says what the value was.
const BEFORE: &str = "# before ";
/// The same for a setting that the kernel changes along with it.
const ALONG: &str = "# along ";
/// Longer ones aren't taken.
const LONGEST: usize = 200;

/// The file of a setting. As in the files of sysctl: when a slash comes first, the dots belong to the names.
pub fn place(name: &str) -> PathBuf {
    let swapped = |c: char| match c {
        '.' => '/',
        '/' => '.',
        c => c,
    };
    let by_dots = name.find(['.', '/']).is_none_or(|at| name[at..].starts_with('.'));
    if by_dots { name.chars().map(swapped).collect::<String>().into() } else { name.into() }
}

/// The other way round.
pub fn name(place: &Path) -> String {
    let swapped = |part: Component| part.as_os_str().to_string_lossy().replace('.', "/");
    place.components().map(swapped).collect::<Vec<_>>().join(".")
}

/// The value in one line, with one space between its words.
pub fn plain(value: &str) -> String {
    value.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(", ")
}

/// What it is now. None: it isn't there, or only the administrator can see it.
pub fn now(pc: &Pc, place: &Path) -> Option<String> {
    let file = pc.path("/proc/sys").join(place);
    // some of them do something when they are read or written, and a mount point would be mounted by it
    std::fs::read(file).ok().map(|bytes| plain(&String::from_utf8_lossy(&bytes)))
}

/// A setting that has a name for itself and not for several.
pub fn is_one(place: &Path) -> bool {
    !place.to_string_lossy().contains(['*', '?', '['])
}

/// What the files say, by setting: the value and the file that has the last word.
pub fn chosen(pc: &Pc) -> BTreeMap<PathBuf, (String, PathBuf)> {
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for place in PLACES {
        for file in pc.list(place).into_iter().filter(|f| f.extension().is_some_and(|e| e == "conf")) {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            files.entry(name.clone()).or_insert_with(|| Path::new(place).join(name));
        }
    }
    let mut order: Vec<PathBuf> = files.into_values().collect();
    let main = PathBuf::from("/etc/sysctl.conf");
    let linked = order.iter().any(|f| pc.path(f).canonicalize().is_ok_and(|to| to.ends_with("etc/sysctl.conf")));
    if !linked && !pc.exists("/run/systemd/system") {
        order.push(main); // systemd only reads it where a link in the folders leads to it
    }
    let mut found = BTreeMap::new();
    for file in order {
        for (place, value) in lines_of(&pc.read(&file).unwrap_or_default()) {
            found.insert(place, (value, file.clone()));
        }
    }
    found
}

fn lines_of(text: &str) -> Vec<(PathBuf, String)> {
    let rows = text.lines().map(str::trim).filter(|l| !l.starts_with(['#', ';']));
    rows.filter_map(|line| line.split_once('=')).map(|(name, value)| (place(name.trim().trim_start_matches('-')), plain(value))).collect()
}

/// Of each two, only one counts: the kernel sets the other one to 0.
const PAIRS: [(&str, &str); 3] = [
    ("vm/dirty_ratio", "vm/dirty_bytes"),
    ("vm/dirty_background_ratio", "vm/dirty_background_bytes"),
    ("vm/overcommit_ratio", "vm/overcommit_kbytes"),
];

pub fn pair(place: &Path) -> Option<&'static Path> {
    let other = |(one, two): &(&'static str, &'static str)| match place.to_str()? {
        name if name == *one => Some(Path::new(*two)),
        name if name == *two => Some(Path::new(*one)),
        _ => None,
    };
    PAIRS.iter().find_map(other)
}

/// The one of a pair that is an amount. A 0 for it only says that the other one counts. Most don't take it, and one sets the other to 0, too.
pub fn is_amount(place: &Path) -> bool {
    PAIRS.iter().any(|(_, amount)| place == Path::new(amount))
}

/// What the kernel changes along with this one.
pub fn along(place: &Path) -> Option<&'static Path> {
    let forwards = ["net/ipv4/ip_forward", "net/ipv4/conf/all/forwarding"].iter().any(|one| place == Path::new(one));
    pair(place).or_else(|| forwards.then(|| Path::new("net/ipv4/conf/all/accept_redirects")))
}

/// The kernel hands this one on to every network card: the folder with the cards, and the name of the setting in there.
pub fn for_all_cards(place: &Path) -> Option<(&'static str, &'static str)> {
    match place.to_str()? {
        "net/ipv4/ip_forward" | "net/ipv4/conf/all/forwarding" => Some(("net/ipv4/conf", "forwarding")),
        "net/ipv6/conf/all/forwarding" => Some(("net/ipv6/conf", "forwarding")),
        "net/ipv6/conf/all/disable_ipv6" => Some(("net/ipv6/conf", "disable_ipv6")),
        _ => None,
    }
}

/// The same setting of each single card.
pub fn of_cards(pc: &Pc, place: &Path) -> Vec<PathBuf> {
    let Some((folder, name)) = for_all_cards(place) else { return vec![] };
    let cards = names_in(&pc.path("/proc/sys").join(folder)).into_iter().filter(|card| card != "all");
    cards.map(|card| Path::new(folder).join(card).join(name)).collect()
}

/// What was changed here.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ours {
    pub place: PathBuf,
    /// As it was before the first change.
    pub before: String,
    pub value: String,
    /// What the kernel changes along with it was this before.
    pub along: Option<String>,
}

/// Reads a file of ours.
pub fn read(text: &str) -> Vec<Ours> {
    let before: BTreeMap<PathBuf, String> =
        lines_of(&text.lines().filter_map(|line| line.strip_prefix(BEFORE)).collect::<Vec<_>>().join("\n")).into_iter().collect();
    let along: BTreeMap<PathBuf, String> =
        lines_of(&text.lines().filter_map(|line| line.strip_prefix(ALONG)).collect::<Vec<_>>().join("\n")).into_iter().collect();
    let ours = |(place, value): (PathBuf, String)| Ours {
        before: before.get(&place).cloned().unwrap_or_default(),
        along: along.get(&place).cloned(),
        place,
        value,
    };
    lines_of(text).into_iter().map(ours).collect()
}

/// The other way round.
pub fn written(all: &[Ours]) -> String {
    let mut text = String::from("# Made by Tux Crew. “Put back” there takes a line away again, and the value goes back to what it was.\n");
    for one in all {
        let name = name(&one.place);
        text += &format!("{BEFORE}{name} = {}\n", one.before);
        text += &one.along.as_ref().map(|value| format!("{ALONG}{name} = {value}\n")).unwrap_or_default();
        text += &format!("{name} = {}\n", one.value);
    }
    text
}

/// What was changed here, and whether it is for each start.
pub fn ours(pc: &Pc) -> Vec<(Ours, bool)> {
    let of = |file: PathBuf, kept: bool| read(&pc.read(file).unwrap_or_default()).into_iter().map(move |one| (one, kept));
    let mut all: Vec<(Ours, bool)> = of(Path::new(FOLDER).join(FILE), true).collect();
    let more: Vec<(Ours, bool)> = of(FOR_NOW.into(), false).filter(|(one, _)| !all.iter().any(|(kept, _)| kept.place == one.place)).collect();
    all.extend(more);
    all
}

/// Why one can't be changed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum No {
    /// The kernel only shows it, or it isn't there.
    Fixed,
    /// The name of a program that the kernel starts with all rights.
    Program,
}

const PROGRAMS: [&str; 6] =
    ["kernel/core_pattern", "kernel/modprobe", "kernel/hotplug", "kernel/poweroff_cmd", "kernel/usermodehelper", "fs/binfmt_misc"];

/// Can this one be changed here? Without a link anywhere on the way to it.
pub fn no(pc: &Pc, place: &Path) -> Option<No> {
    use std::os::unix::fs::PermissionsExt;
    let usual = |part: Component| match part {
        Component::Normal(name) => name
            .to_str()
            .is_some_and(|name| !name.is_empty() && name.len() < 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.:@".contains(&b))),
        _ => false,
    };
    // it goes into a line of a file, and into the words of a command
    let first = place.components().next().is_some_and(|c| c.as_os_str().to_string_lossy().starts_with(|c: char| c.is_ascii_lowercase()));
    if !first || place.components().count() < 2 || !place.components().all(usual) {
        return Some(No::Fixed);
    }
    if place == Path::new("kernel/tainted") {
        return Some(No::Fixed); // it can only get more
    }
    if PROGRAMS.iter().any(|one| place.starts_with(one)) {
        return Some(No::Program);
    }
    let mut at = pc.path("/proc/sys");
    let mut about = None;
    for part in place.components() {
        at.push(part);
        about = at.symlink_metadata().ok().filter(|about| !about.is_symlink());
        if about.is_none() {
            return Some(No::Fixed);
        }
    }
    // some can only be written, and so nobody could say what was in them before
    let fine = about.is_some_and(|about| about.is_file() && about.permissions().mode() & 0o600 == 0o600);
    (!fine).then_some(No::Fixed)
}

/// What can be written into one, and stands in a line of a file as it is.
pub fn is_value(value: &str) -> bool {
    !value.is_empty() && value.len() <= LONGEST && value.trim() == value && value.bytes().all(|b| (b' '..=b'~').contains(&b))
}

/// From this value, the kernel doesn't go back until the next start.
pub fn is_one_way(place: &Path, value: &str) -> bool {
    match place.to_str() {
        Some("kernel/modules_disabled" | "kernel/kexec_load_disabled" | "kernel/unprivileged_bpf_disabled") => value == "1",
        Some("kernel/yama/ptrace_scope") => value == "3",
        // they only get smaller
        Some("kernel/kexec_load_limit_panic" | "kernel/kexec_load_limit_reboot") => true,
        _ => false,
    }
}

/// This at each start would leave the PC without most of its drivers, and with nothing on the screen to take it back.
pub fn is_for_now_only(place: &Path) -> bool {
    place == Path::new("kernel/modules_disabled")
}

/// Does it belong to a part of the kernel that the firewall, or programs for containers and virtual machines, only load after the start? If it isn't
/// there yet when the values are set, nothing sets this one.
pub fn comes_late(place: &Path) -> bool {
    ["net/netfilter", "net/bridge"].iter().any(|folder| place.starts_with(folder))
}

/// Can nothing on this PC stop working by it? All others are only tried out until somebody says that they can stay.
pub fn is_harmless(place: &Path, value: &str) -> bool {
    let number = value.parse::<u64>().ok();
    let from = |least: u64, most: u64| number.is_some_and(|n| (least..=most).contains(&n));
    match place.to_str() {
        Some("vm/swappiness") => from(0, 200),
        // not less than the kernel has where nobody sets them
        Some(EVENTS) => from(16_384, 1 << 24),
        Some(INSTANCES) => from(128, 1 << 20),
        Some(WATCHES) => from(8_192, 1 << 24),
        _ => false,
    }
}

pub const SWAPPINESS: &str = "vm/swappiness";
pub const EVENTS: &str = "fs/inotify/max_queued_events";
pub const INSTANCES: &str = "fs/inotify/max_user_instances";
pub const WATCHES: &str = "fs/inotify/max_user_watches";

#[cfg(test)]
mod tests {
    use super::*;

    fn pc() -> (tempfile::TempDir, Pc) {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        for (name, value) in [("vm/swappiness", "60\n"), ("net/ipv4/tcp_rmem", "4096\t131072\t6291456\n"), ("net/ipv4/conf/eth0.1/forwarding", "0\n")]
        {
            pc.put(&format!("/proc/sys/{name}"), value);
        }
        (top, pc)
    }

    #[test]
    fn what_only_the_next_start_takes_back() {
        for (name, value, yes) in [
            ("kernel/modules_disabled", "1", true),
            ("kernel/modules_disabled", "0", false),
            // these can only get smaller
            ("kernel/kexec_load_limit_panic", "0", true),
            ("kernel/kexec_load_limit_reboot", "5", true),
            ("kernel/panic", "5", false),
        ] {
            assert_eq!(is_one_way(Path::new(name), value), yes, "{name} {value}");
        }
    }

    #[test]
    fn what_is_only_there_later() {
        for (name, yes) in [("net/netfilter/nf_conntrack_max", true), ("net/bridge/bridge-nf-call-iptables", true), ("net/ipv4/ip_forward", false)] {
            assert_eq!(comes_late(Path::new(name)), yes, "{name}");
        }
    }

    #[test]
    fn names_and_places() {
        for (name_, path) in [("net.ipv4.ip_forward", "net/ipv4/ip_forward"), ("net/ipv4/conf/eth0.1/forwarding", "net/ipv4/conf/eth0.1/forwarding")]
        {
            assert_eq!(place(name_), Path::new(path));
        }
        assert_eq!(place("net.ipv4.conf.eth0/1.forwarding"), Path::new("net/ipv4/conf/eth0.1/forwarding"));
        assert_eq!(name(Path::new("net/ipv4/conf/eth0.1/forwarding")), "net.ipv4.conf.eth0/1.forwarding");
    }

    #[test]
    fn what_can_be_changed() {
        use std::os::unix::fs::PermissionsExt;
        let (_top, pc) = pc();
        for name in ["vm/swappiness", "net/ipv4/tcp_rmem", "net/ipv4/conf/eth0.1/forwarding"] {
            assert_eq!(no(&pc, Path::new(name)), None, "{name}");
        }
        pc.put("/proc/sys/kernel/tainted", "0\n");
        for name in [
            "",
            "vm",
            "vm/gone",
            "kernel/tainted",
            "/vm/swappiness",
            "../vm/swappiness",
            "vm/../vm/swappiness",
            "vm/swap piness",
            "vm/swappiness=1",
            "vm/*",
        ] {
            assert_eq!(no(&pc, Path::new(name)), Some(No::Fixed), "{name}");
        }
        for name in ["kernel/core_pattern", "kernel/modprobe", "kernel/usermodehelper/bset", "fs/binfmt_misc/register"] {
            pc.put(&format!("/proc/sys/{name}"), "x\n");
            assert_eq!(no(&pc, Path::new(name)), Some(No::Program), "{name}");
        }
        let file = pc.put("/proc/sys/kernel/osrelease", "7\n");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(no(&pc, Path::new("kernel/osrelease")), Some(No::Fixed));
        std::os::unix::fs::symlink(pc.path("/proc/sys/vm"), pc.path("/proc/sys/other")).unwrap();
        assert_eq!(no(&pc, Path::new("other/swappiness")), Some(No::Fixed));
    }

    #[test]
    fn what_changes_along() {
        let of = |name: &str| along(Path::new(name)).map(|place| place.to_str().unwrap());
        assert_eq!((of("vm/dirty_ratio"), of("vm/dirty_bytes"), of("vm/swappiness")), (Some("vm/dirty_bytes"), Some("vm/dirty_ratio"), None));
        assert_eq!(of("net/ipv4/ip_forward"), Some("net/ipv4/conf/all/accept_redirects"));
        assert!(pair(Path::new("net/ipv4/ip_forward")).is_none());
        assert!(is_amount(Path::new("vm/overcommit_kbytes")) && !is_amount(Path::new("vm/overcommit_ratio")));
    }

    #[test]
    fn values() {
        assert!(["1", "4096 131072 6291456", "bbr", "-1"].into_iter().all(is_value));
        assert!(!["", " 1", "1\n", "1\nkernel.x = 2", "é", &"1".repeat(201)].into_iter().any(is_value));
        assert!(is_harmless(Path::new(SWAPPINESS), "200") && is_harmless(Path::new(WATCHES), "524288"));
        for (place, value) in [(SWAPPINESS, "201"), (SWAPPINESS, "x"), (WATCHES, "10"), (INSTANCES, "0"), ("vm/overcommit_memory", "2")] {
            assert!(!is_harmless(Path::new(place), value), "{place} {value}");
        }
    }

    #[test]
    fn our_own_file() {
        let (_top, pc) = pc();
        let one = |place: &str, before: &str, value: &str| Ours { place: place.into(), before: before.into(), value: value.into(), along: None };
        let along = Ours { along: Some("0".into()), ..one("vm/dirty_ratio", "20", "10") };
        assert!(written(std::slice::from_ref(&along)).ends_with("\n# before vm.dirty_ratio = 20\n# along vm.dirty_ratio = 0\nvm.dirty_ratio = 10\n"));
        assert_eq!(read(&written(std::slice::from_ref(&along))), [along]);
        let all = [one("vm/swappiness", "60", "10"), one("net/ipv4/conf/eth0.1/forwarding", "0", "1")];
        let text = written(&all);
        assert!(text.ends_with(
            "\n# before vm.swappiness = 60\nvm.swappiness = 10\n# before net.ipv4.conf.eth0/1.forwarding = 0\nnet.ipv4.conf.eth0/1.forwarding = 1\n"
        ));
        assert_eq!(read(&text), all);
        pc.put(&format!("{FOLDER}/{FILE}"), &text);
        pc.put(FOR_NOW, written(&[one("vm/swappiness", "60", "20"), one("vm/dirty_ratio", "20", "10")]));
        let known = ours(&pc);
        assert_eq!(known.iter().map(|(one, kept)| (one.value.as_str(), *kept)).collect::<Vec<_>>(), [("10", true), ("1", true), ("10", false)]);
        assert_eq!(chosen(&pc)[Path::new("vm/swappiness")], ("10".into(), Path::new(FOLDER).join(FILE)));
        assert!(read("# nothing\n").is_empty());
    }
}
