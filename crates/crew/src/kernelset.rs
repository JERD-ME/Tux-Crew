// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Changing settings of the running kernel (sysctl): which there are on this PC, what is known about them, and the steps that change them or put
//! them back. The admin helper does it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::base64;
use crate::hwinfo::kernel::{Known, PROTECTION, SPEED, below, private};
use crate::pc::Pc;
use crate::step::{self, Fix};
use crate::sysctl::{self, Ours};
use crate::{tr, words};

/// The action of the admin helper.
pub const ACTION: &str = "kernel";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// It was changed here.
    Mine,
    Speed,
    Protection,
    Rest,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub place: PathBuf,
    pub group: Group,
    /// What it is about. "" when only its name is known.
    pub about: String,
    pub now: String,
    /// Its values, and what they mean.
    pub means: Vec<(String, String)>,
    /// What a file says about it, and which one.
    pub file: Option<(String, PathBuf)>,
    pub ours: Option<Ours>,
    /// It was changed here for each start.
    pub kept: bool,
    /// The kernel has it. Another version of the kernel can lack one that was changed here.
    pub there: bool,
}

impl Setting {
    pub fn name(&self) -> String {
        sysctl::name(&self.place)
    }

    /// What people see first.
    pub fn title(&self) -> String {
        if self.about.is_empty() { self.name() } else { self.about.clone() }
    }

    /// A value with what it means, such as "1 (on)".
    pub fn worded(&self, value: &str) -> String {
        self.means.iter().find(|(one, _)| one == value).map_or_else(|| value.into(), |(_, says)| format!("{value} ({says})"))
    }
}

/// Its group and its place in there, what it is about, and what its values mean.
type About = (Group, usize, String, Vec<(String, String)>);

fn known(name: &str) -> Option<About> {
    let find = |group: Group, all: Known| {
        let (at, (_, about, means)) = all.iter().enumerate().find(|(_, (one, ..))| *one == name)?;
        let means = means.iter().map(|(value, says)| (value.to_string(), words::tr(says, &[]))).collect();
        Some((group, at, words::tr(about, &[]), means))
    };
    find(Group::Speed, SPEED).or_else(|| find(Group::Protection, PROTECTION))
}

/// All that can be changed here, those that were changed first.
pub fn read(pc: &Pc) -> Vec<Setting> {
    let top = pc.path("/proc/sys");
    let mut places = vec![];
    for part in ["fs", "kernel", "net", "vm", "user", "dev", "abi", "debug"] {
        below(&top, Path::new(part), &mut places);
    }
    let (files, ours) = (sysctl::chosen(pc), sysctl::ours(pc));
    // those of a single network card are only of interest when a file names them
    places.extend(files.keys().chain(ours.iter().map(|(one, _)| &one.place)).cloned());
    let places: BTreeSet<PathBuf> = places.into_iter().collect();
    let mut all: Vec<(usize, Setting)> = places
        .into_iter()
        .filter(|place| !private(&sysctl::name(place)))
        .filter_map(|place| {
            let now = sysctl::now(pc, &place).filter(|_| sysctl::no(pc, &place).is_none());
            let there = now.is_some();
            let (group, at, about, means) = known(&sysctl::name(&place)).unwrap_or((Group::Rest, 0, String::new(), vec![]));
            let mine = ours.iter().find(|(one, _)| one.place == place).cloned();
            (there || mine.is_some()).then_some(())?;
            let group = if mine.is_some() { Group::Mine } else { group };
            let kept = mine.as_ref().is_some_and(|(_, kept)| *kept);
            let file = files.get(&place).cloned();
            Some((at, Setting { group, about, now: now.unwrap_or_default(), means, file, ours: mine.map(|(one, _)| one), kept, there, place }))
        })
        .collect();
    all.sort_by_key(|(at, one)| (one.group, *at));
    all.into_iter().map(|(_, one)| one).collect()
}

/// Only these, in this order, as far as the kernel has them.
pub fn some(pc: &Pc, places: &[&str]) -> Vec<Setting> {
    let all = read(pc);
    places.iter().filter_map(|place| all.iter().find(|one| one.place == Path::new(place)).cloned()).collect()
}

/// Is the PC easier to attack with the new value?
pub fn weakens(place: &Path, old: &str, new: &str) -> bool {
    const LESS: [&str; 13] = [
        "kernel/randomize_va_space",
        "kernel/kptr_restrict",
        "kernel/dmesg_restrict",
        "kernel/yama/ptrace_scope",
        "kernel/apparmor_restrict_unprivileged_userns",
        "kernel/perf_event_paranoid",
        "fs/protected_symlinks",
        "fs/protected_hardlinks",
        "fs/protected_fifos",
        "fs/protected_regular",
        "net/ipv4/tcp_syncookies",
        "net/core/bpf_jit_harden",
        "vm/mmap_min_addr",
    ];
    const MORE: [&str; 3] = ["kernel/unprivileged_userns_clone", "net/ipv4/ip_forward", "net/ipv6/conf/all/forwarding"];
    let (Ok(old), Ok(new)) = (old.parse::<i64>(), new.parse::<i64>()) else { return false };
    let text = place.to_string_lossy();
    match &*text {
        // 1 can't be taken back, 2 can
        "kernel/unprivileged_bpf_disabled" => new == 0 && old != 0,
        name if LESS.contains(&name) => new < old,
        name if MORE.contains(&name) => new > old,
        // only strict and loose protect, and strict does so more
        name if name.ends_with("/rp_filter") => [0, 2, 1].iter().position(|n| *n == new) < [0, 2, 1].iter().position(|n| *n == old),
        name if ["/accept_redirects", "/accept_source_route", "/send_redirects"].iter().any(|end| name.ends_with(end)) => new > old,
        // here, 1 is the most open one
        "fs/suid_dumpable" => [0, 2, 1].iter().position(|n| *n == new) > [0, 2, 1].iter().position(|n| *n == old),
        "kernel/sysrq" => new != old && new != 0 && (new == 1 || old != 1 && new & !old != 0),
        _ => false,
    }
}

/// Why this value can't be set, as far as that is known.
pub fn refused(s: &Setting, value: &str) -> Option<String> {
    if !sysctl::is_value(value) {
        return Some(tr!("Type the new value first: numbers or words, without special letters."));
    }
    let other = sysctl::pair(&s.place).filter(|_| sysctl::is_amount(&s.place) && value == "0")?;
    Some(tr!("0 means that {name} counts. Change that one instead, and this one becomes 0 by itself.", name = sysctl::name(other)))
}

/// What is to know before it is changed, and whether that is a warning.
fn about(s: &Setting, value: &str, kept: bool) -> (String, bool) {
    let weaker = weakens(&s.place, &s.now, value);
    let one_way = sysctl::is_one_way(&s.place, value) && s.now != value;
    let mut note = vec![tr!("It is {value} now.", value = s.worded(&s.now))];
    if weaker {
        note.push(tr!("With the new value, the PC is protected less than now. Only do this if something needs it."));
    }
    if let Some(other) = sysctl::pair(&s.place).filter(|_| s.now != value) {
        note.push(tr!("Only one of the two counts, so the kernel sets {name} to 0 with it.", name = sysctl::name(other)));
    }
    if s.now != value && sysctl::for_all_cards(&s.place).is_some() {
        note.push(tr!("The kernel gives this value to every network card, and so does putting it back later."));
    }
    if one_way {
        note.push(tr!("The kernel doesn't go back from this value until the PC is started again."));
    } else if s.now != value && !sysctl::is_harmless(&s.place, value) {
        note.push(tr!("A wrong value can make programs or the whole PC fail. So it is only tried out at first: without another yes within 30 seconds, it goes back by itself."));
    }
    note.push(if kept {
        tr!("It is set again at each start of the PC. “Put back” takes that away.")
    } else {
        tr!("It ends with the next start of the PC.")
    });
    if kept && sysctl::comes_late(&s.place) {
        note.push(tr!("That only works if this part of the kernel is loaded by then, which the firewall or programs for containers often do later."));
    }
    (note.join(" "), weaker || one_way)
}

pub fn set(s: &Setting, value: &str, kept: bool) -> Fix {
    let (note, grave) = about(s, value, kept);
    let id = format!("{ACTION} set {} {} {}", s.name(), base64::encode(value.as_bytes()), if kept { "kept" } else { "now" });
    let title = tr!("Set {name} to {value}", name = s.name(), value = s.worded(value));
    Fix { record: "tool".into(), partly: step::in_part(), grave, ..Fix::admin(id, title, note) }
}

/// None: it wasn't changed here.
pub fn back(s: &Setting) -> Option<Fix> {
    let ours = s.ours.as_ref()?;
    let step = |note: String| {
        Some(Fix {
            record: "tool".into(),
            partly: step::in_part(),
            ..Fix::admin(format!("{ACTION} back {}", s.name()), tr!("Put {name} back", name = s.name()), note)
        })
    };
    if !s.there {
        return step(tr!("This kernel doesn't have it, so only the line for it is taken out of the file."));
    }
    let ours_too = |file: &Path| file == Path::new(sysctl::FOLDER).join(sysctl::FILE);
    // a file of the system that says something else by now counts more than what was there before
    let value = s.file.as_ref().filter(|(_, file)| !ours_too(file)).map_or(&ours.before, |(value, _)| value);
    let note = tr!("It is {now} now, and was {before} before it was changed here.", now = s.worded(&s.now), before = s.worded(value));
    step(note)
}

/// Is the swap of this PC compressed memory? None: it has no swap.
pub fn swaps_to_memory(pc: &Pc) -> Option<bool> {
    let text = pc.read("/proc/swaps")?;
    let first = text.lines().skip(1).find(|line| !line.trim().is_empty())?;
    Some(first.starts_with("/dev/zram"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    fn home() -> Home {
        let home = Home::new();
        for (name, value) in [
            ("vm/swappiness", "60"),
            ("vm/user_reserve_kbytes", "131072"),
            ("kernel/kptr_restrict", "1"),
            ("kernel/core_pattern", "core"),
            ("kernel/hostname", "mine"),
            ("net/ipv4/conf/all/rp_filter", "2"),
            ("net/ipv4/conf/eth0/rp_filter", "2"),
        ] {
            home.pc.put(&format!("/proc/sys/{name}"), format!("{value}\n"));
        }
        home
    }

    #[test]
    fn what_can_be_changed_and_what_is_known() {
        let home = home();
        let names = |all: &[Setting]| all.iter().map(|one| one.name()).collect::<Vec<_>>();
        let all = read(&home.pc);
        assert_eq!(names(&all), ["vm.swappiness", "kernel.kptr_restrict", "net.ipv4.conf.all.rp_filter", "vm.user_reserve_kbytes"]);
        assert_eq!((all[1].title().as_str(), all[1].worded(&all[1].now).as_str()), ("Kernel addresses hidden", "1 (from normal programs)"));
        assert_eq!(all[3].title(), "vm.user_reserve_kbytes");
        // one that a file names, and one that was changed here
        home.pc.put("/etc/sysctl.d/10-a.conf", "net.ipv4.conf.eth0.rp_filter = 1\n");
        let ours = Ours { place: "vm/user_reserve_kbytes".into(), before: "131072".into(), value: "1".into(), along: None };
        home.pc.put("/etc/sysctl.d/99-tux-crew.conf", sysctl::written(std::slice::from_ref(&ours)));
        let all = read(&home.pc);
        assert_eq!((all[0].name().as_str(), all[0].group, all[0].kept), ("vm.user_reserve_kbytes", Group::Mine, true));
        assert_eq!(names(&all)[4], "net.ipv4.conf.eth0.rp_filter");
        assert_eq!(all[4].file.as_ref().unwrap().1, Path::new("/etc/sysctl.d/10-a.conf"));
        assert_eq!(names(&some(&home.pc, &["fs/none", "vm/swappiness"])), ["vm.swappiness"]);
    }

    #[test]
    fn what_makes_it_weaker() {
        let is = |place: &str, old: &str, new: &str| weakens(Path::new(place), old, new);
        for (place, old, new) in [
            ("kernel/kptr_restrict", "1", "0"),
            ("kernel/unprivileged_bpf_disabled", "2", "0"),
            ("net/ipv4/ip_forward", "0", "1"),
            ("net/ipv4/conf/all/rp_filter", "1", "2"),
            ("net/ipv4/conf/all/rp_filter", "2", "0"),
            ("fs/suid_dumpable", "2", "1"),
            ("kernel/sysrq", "16", "1"),
            ("kernel/sysrq", "16", "20"),
            ("net/ipv4/conf/all/accept_redirects", "0", "1"),
        ] {
            assert!(is(place, old, new), "{place} from {old} to {new}");
            assert!(!is(place, new, old), "{place} from {new} to {old}");
            assert!(!is(place, old, old), "{place}");
        }
        assert!(!is("kernel/unprivileged_bpf_disabled", "2", "1") && !is("kernel/unprivileged_bpf_disabled", "1", "2"));
        assert!(!is("vm/swappiness", "60", "10") && !is("kernel/kptr_restrict", "1", "x"));
    }

    #[test]
    fn the_steps() {
        let home = home();
        let [s] = &some(&home.pc, &["vm/swappiness"])[..] else { panic!() };
        let fix = set(s, "10", true);
        assert_eq!(
            (fix.id.as_str(), fix.title.as_str(), fix.root, fix.grave),
            ("kernel set vm.swappiness MTA= kept", "Set vm.swappiness to 10", true, false)
        );
        assert_eq!(fix.note, "It is 60 now. It is set again at each start of the PC. “Put back” takes that away.");
        assert!(set(s, "999", false).note.contains("within 30 seconds") && back(s).is_none());
        home.pc.put("/proc/sys/net/netfilter/nf_conntrack_max", "65536\n");
        let [late] = &some(&home.pc, &["net/netfilter/nf_conntrack_max"])[..] else { panic!() };
        for kept in [true, false] {
            assert_eq!(set(late, "131072", kept).note.contains("if this part of the kernel is loaded by then"), kept);
        }
        let [k] = &some(&home.pc, &["kernel/kptr_restrict"])[..] else { panic!() };
        let fix = set(k, "0", true);
        assert!(fix.grave && fix.title == "Set kernel.kptr_restrict to 0 (no)" && fix.note.contains("protected less"), "{fix:?} {}", fix.note);
        home.pc
            .put(sysctl::FOR_NOW, sysctl::written(&[Ours { place: "vm/swappiness".into(), before: "60".into(), value: "10".into(), along: None }]));
        home.pc.put("/proc/sys/vm/swappiness", "10\n");
        let fix = back(&some(&home.pc, &["vm/swappiness"])[0]).unwrap();
        assert_eq!((fix.id.as_str(), fix.note.as_str()), ("kernel back vm.swappiness", "It is 10 now, and was 60 before it was changed here."));
    }

    #[test]
    fn of_a_pair_only_one_counts() {
        let home = home();
        home.pc.put("/proc/sys/vm/dirty_ratio", "20\n");
        home.pc.put("/proc/sys/vm/dirty_bytes", "0\n");
        let [ratio, bytes] = &some(&home.pc, &["vm/dirty_ratio", "vm/dirty_bytes"])[..] else { panic!() };
        assert!(
            refused(bytes, "0").unwrap().contains("0 means that vm.dirty_ratio counts.")
                && refused(ratio, "0").is_none()
                && refused(ratio, "é").is_some()
        );
        assert!(set(bytes, "5000000", true).note.contains("sets vm.dirty_ratio to 0 with it"));
    }

    #[test]
    fn one_that_this_kernel_lacks() {
        let home = home();
        let ours = Ours { place: "vm/gone".into(), before: "1".into(), value: "2".into(), along: None };
        home.pc.put("/etc/sysctl.d/99-tux-crew.conf", sysctl::written(&[ours]));
        home.pc.put("/etc/sysctl.d/10-a.conf", "vm.gone_too = 1\n");
        let all = read(&home.pc);
        assert_eq!((all[0].name().as_str(), all[0].there, all.iter().filter(|one| !one.there).count()), ("vm.gone", false, 1));
        assert!(back(&all[0]).unwrap().note.starts_with("This kernel doesn't have it"));
    }

    #[test]
    fn where_it_swaps_to() {
        let home = home();
        assert_eq!(swaps_to_memory(&home.pc), None);
        home.pc.put("/proc/swaps", "Filename Type Size Used Priority\n");
        assert_eq!(swaps_to_memory(&home.pc), None);
        home.pc.put("/proc/swaps", "Filename Type Size Used Priority\n/dev/zram0 partition 8388604 0 100\n");
        assert_eq!(swaps_to_memory(&home.pc), Some(true));
    }
}
