// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Changing a setting of the running kernel, for now or for each start, and putting it back. What could stop something from working is only tried
//! out until the user says that it can stay. Which ones can be changed at all, `crew_base::sysctl` says.

use std::io;
use std::path::{Path, PathBuf};

use crew_base::sysctl::{self, FILE, FOLDER, FOR_NOW, No, Ours};
use crew_base::text::reason;
use crew_base::{base64, ended};

use crate::helper::{Helper, Step, WRONG};
use crate::nft::stays;
use crate::own::Own;

/// This setting, if it is one that can be changed here.
fn known(h: &Helper, name: &str) -> Result<PathBuf, i32> {
    let place = sysctl::place(name);
    match sysctl::no(&h.pc, &place) {
        None => Ok(place),
        Some(No::Fixed) => h.end(WRONG, "Refused: the kernel has no such setting, or it can't be changed."),
        Some(No::Program) => h.end(WRONG, "Refused: it names a program that the kernel starts with all rights. Only change it by hand."),
    }
}

/// Gives the kernel this value. What it makes of it can be another one.
fn write(h: &Helper, place: &Path, value: &str) -> Step {
    let name = sysctl::name(place);
    if h.have("sysctl") {
        return h.step(&["sysctl", "-w", &format!("{name}={value}")]);
    }
    direct(h, place, value).or_else(|e| h.end(ended::FAILED, format!("{name}: {}", reason(&e))))
}

/// The same without another program.
fn direct(h: &Helper, place: &Path, value: &str) -> io::Result<()> {
    std::fs::write(h.pc.path("/proc/sys").join(place), format!("{value}\n"))
}

/// Brings back what a setting was, and what the kernel has changed along with it. quick: first without another program, because the kernel may not
/// start one any more. Says whether all is as it was.
fn put_back(h: &Helper, was: &Ours, quick: bool) -> bool {
    let mut all = vec![(was.place.as_path(), was.before.as_str())];
    all.extend(sysctl::along(&was.place).zip(was.along.as_deref()));
    // the one of a pair that counted sets the other one to 0 again. Whoever writes a 0 into that one can do the same to the first
    let is_pair = sysctl::pair(&was.place).is_some() && all.iter().any(|(_, value)| *value != "0");
    let are_back = || all.iter().all(|(place, value)| sysctl::now(&h.pc, place).as_deref() == Some(*value));
    for quick in [quick, !quick] {
        if are_back() {
            break;
        }
        for (place, value) in all.iter().filter(|(_, value)| !is_pair || *value != "0") {
            let _ = if quick || value.is_empty() { direct(h, place, value).is_ok() } else { write(h, place, value).is_ok() };
        }
    }
    are_back()
}

/// The folder of a file of ours, and its name in there.
fn parted(kept: bool) -> (&'static str, &'static str) {
    if kept { (FOLDER, FILE) } else { FOR_NOW.rsplit_once('/').expect("it is a path") }
}

/// Changes one of the two files of ours. without: these settings aren't in it any more.
fn note(h: &Helper, kept: bool, without: &[&Path], new: Option<Ours>) -> io::Result<()> {
    let (folder, file) = parted(kept);
    if new.is_none() && !h.pc.path(folder).is_dir() {
        return Ok(());
    }
    let folder = Own::found(&h.pc, folder)?;
    let mut all = if folder.has(file) { sysctl::read(&folder.read(file)?) } else { vec![] };
    let before = all.len();
    all.retain(|one| !without.contains(&one.place.as_path()));
    if all.len() == before && new.is_none() {
        return Ok(());
    }
    all.extend(new);
    // at the start, a later line has the last word on what the kernel changes along with this one
    all.sort_by_key(|one| sysctl::along(&one.place).is_none());
    if all.is_empty() { folder.remove(file) } else { folder.put(file, 0o644, sysctl::written(&all)) }
}

/// kernel set <name> <value, in base64> <kept|now> | kernel back <name>
pub fn kernel(h: &mut Helper, words: &[&str]) -> Step {
    match *words {
        ["set", name, value, how @ ("kept" | "now")] => {
            let place = known(h, name)?;
            let value = base64::decode(value).and_then(|bytes| String::from_utf8(bytes).ok()).filter(|value| sysctl::is_value(value));
            let Some(value) = value else { return h.end(WRONG, "Refused: that isn't a value for it.") };
            set(h, &place, &value, how == "kept")
        }
        ["back", name] => back(h, name),
        _ => h.end(WRONG, "Unknown action."),
    }
}

fn set(h: &mut Helper, place: &Path, value: &str, kept: bool) -> Step {
    if kept && sysctl::is_for_now_only(place) {
        return h.end(WRONG, "Refused: at each start, this would leave the PC without most of its drivers.");
    }
    let Some(before) = sysctl::now(&h.pc, place) else { return h.end(ended::FAILED, "Its value can't be read, so there would be no way back.") };
    let along = sysctl::along(place).and_then(|place| sysctl::now(&h.pc, place));
    let was = Ours { place: place.into(), before: before.clone(), value: value.into(), along: along.clone() };
    let cards: Vec<(PathBuf, String)> =
        sysctl::of_cards(&h.pc, place).into_iter().filter_map(|card| Some((card.clone(), sysctl::now(&h.pc, &card)?))).collect();
    let wanted = sysctl::plain(value);
    if before != wanted {
        write(h, place, value)?;
        let real = sysctl::now(&h.pc, place).unwrap_or_default();
        if real == before {
            return h.end(ended::FAILED, format!("The kernel didn't take it. It is still {before}."));
        }
        if real != wanted {
            h.say(format!("The kernel made {real} of it."));
        }
        if !sysctl::is_harmless(place, value) && !sysctl::is_one_way(place, value) && !stays(h) {
            let is_back = put_back(h, &was, true);
            for (card, value) in cards.iter().filter(|(card, value)| sysctl::now(&h.pc, card).is_some_and(|now| now != *value)) {
                let _ = direct(h, card, value);
            }
            return match is_back {
                true => h.end(ended::STOPPED, format!("It is {before} again.")),
                false => h.end(ended::FAILED, "Needs you: the old value couldn't be put back. The next start of the PC brings it back."),
            };
        }
    }
    let now = sysctl::along(place).and_then(|other| Some((other, sysctl::now(&h.pc, other)?)));
    if let Some((other, now)) = now.filter(|(_, now)| Some(now) != along.as_ref()) {
        h.say(format!("With it, the kernel has set {} to {now}.", sysctl::name(other)));
    }
    let ours = first(h, was);
    let gone: Vec<&Path> = [place].into_iter().chain(sysctl::pair(place)).collect();
    let name = sysctl::name(place);
    if !kept {
        if note(h, false, &gone, Some(ours)).is_err() {
            h.say("It couldn't be noted what it was before.");
        }
        h.say(format!("{name} stays like this until the next start of the PC."));
        return Ok(());
    }
    if let Err(e) = note(h, true, &gone, Some(ours)) {
        return h.end(ended::FAILED, format!("It only counts until the next start of the PC: {FOLDER}/{FILE} couldn't be written. {}", reason(&e)));
    }
    let _ = note(h, false, &gone, None);
    match sysctl::chosen(&h.pc).get(place) {
        Some((_, file)) if *file != Path::new(FOLDER).join(FILE) => {
            let file = file.display();
            h.end(
                ended::PARTLY,
                format!("At the next start, {file} sets it again: that file comes after {FOLDER}/{FILE}. Take the line out of it by hand."),
            )
        }
        _ => {
            h.say(format!("{name} is set like this at each start of the PC, in {FOLDER}/{FILE}."));
            if sysctl::comes_late(place) {
                h.say("That only works if this part of the kernel is loaded by then. Look here once more after the next start.");
            }
            Ok(())
        }
    }
}

/// The same with what it was before the first change here.
fn first(h: &Helper, new: Ours) -> Ours {
    let all = sysctl::ours(&h.pc);
    let of = |place: &Path| all.iter().map(|(one, _)| one).find(|one| one.place == place);
    if let Some(old) = of(&new.place) {
        return Ours { before: old.before.clone(), along: old.along.clone(), ..new };
    }
    match sysctl::pair(&new.place).and_then(of) {
        Some(Ours { before, along: Some(along), .. }) => Ours { before: along.clone(), along: Some(before.clone()), ..new },
        _ => new,
    }
}

fn back(h: &mut Helper, name: &str) -> Step {
    let place = &sysctl::place(name);
    let Some((mut was, _)) = sysctl::ours(&h.pc).into_iter().find(|(one, _)| one.place == *place) else {
        return h.end(ended::FAILED, "It wasn't changed here, or it was put back already.");
    };
    if let Err(e) = note(h, true, &[place], None) {
        return h.end(ended::FAILED, format!("{FOLDER}/{FILE} couldn't be changed: {}", reason(&e)));
    }
    let _ = note(h, false, &[place], None);
    if sysctl::no(&h.pc, place).is_some() {
        h.say(format!("This kernel doesn't have {name}, so only the line for it is gone."));
        return Ok(());
    }
    // another file of the system can set them, and may say something else by now
    let chosen = sysctl::chosen(&h.pc);
    let file = |place: &Path| chosen.get(place).map(|(value, _)| value.clone());
    let other = sysctl::along(place).and_then(file);
    match (file(place), other) {
        // a 0 says nothing: the other one counts then
        (Some(value), _) if sysctl::pair(place).is_some() && value != "0" => (was.before, was.along) = (value, None),
        (Some(_), other) if sysctl::pair(place).is_some() => {
            if other.is_some() {
                (was.before, was.along) = ("0".into(), other);
            }
        }
        (None, Some(other)) if sysctl::pair(place).is_some() => (was.before, was.along) = ("0".into(), Some(other)),
        (value, other) => {
            was.before = value.unwrap_or(was.before);
            was.along = other.or(was.along);
        }
    }
    if !put_back(h, &was, false) {
        return h.end(ended::PARTLY, "The kernel doesn't take the old value now. It is back at the next start of the PC.");
    }
    h.say(format!("{name} is {} again.", was.before));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    /// A kernel that takes what sysctl gives it.
    fn bench() -> Bench {
        let b = Bench::new();
        b.pc.put("/proc/sys/vm/swappiness", "60\n");
        b.pc.put("/proc/sys/vm/overcommit_memory", "0\n");
        b.pc.put("/proc/sys/kernel/modules_disabled", "0\n");
        std::fs::create_dir_all(b.pc.path("/etc")).unwrap();
        let top = b.pc.path("/proc/sys");
        let script = format!(
            "n=${{2%%=*}}; v=${{2#*=}}; p=; while [ \"$n\" != \"${{n#*.}}\" ]; do p=$p${{n%%.*}}/; n=${{n#*.}}; done\n[ \"$v\" = bad ] || printf '%s\\n' \"$v\" >\"{}/$p$n\"\necho \"${{2%%=*}} = $v\"",
            top.display()
        );
        b.program("sysctl", &script);
        b
    }

    fn line(name: &str, value: &str, how: &str) -> String {
        format!("kernel set {name} {} {how}", base64::encode(value.as_bytes()))
    }

    fn file(b: &Bench) -> String {
        b.pc.read(format!("{FOLDER}/{FILE}")).unwrap_or_default().lines().skip(1).collect::<Vec<_>>().join("|")
    }

    #[test]
    fn for_each_start_and_back() {
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act(&line("vm.swappiness", "10", "kept")), Ok(()));
        assert_eq!(b.said(), "vm.swappiness = 10\nvm.swappiness is set like this at each start of the PC, in /etc/sysctl.d/99-tux-crew.conf.\n");
        assert_eq!((b.pc.word("/proc/sys/vm/swappiness"), file(&b)), ("10".into(), "# before vm.swappiness = 60|vm.swappiness = 10".into()));
        // the first value is the one that comes back
        assert_eq!(h.act(&line("vm.swappiness", "20", "kept")), Ok(()));
        assert_eq!(file(&b), "# before vm.swappiness = 60|vm.swappiness = 20");
        b.said();
        assert_eq!(h.act("kernel back vm.swappiness"), Ok(()));
        assert_eq!(b.said(), "vm.swappiness = 60\nvm.swappiness is 60 again.\n");
        assert!(!b.pc.exists(format!("{FOLDER}/{FILE}")));
        assert_eq!(h.act("kernel back vm.swappiness"), Err(ended::FAILED));
    }

    /// Such a part of the kernel is only loaded after the values are set at the start.
    #[test]
    fn what_may_come_too_late() {
        let b = bench();
        b.pc.put("/proc/sys/net/netfilter/nf_conntrack_max", "65536\n");
        let mut h = b.helper();
        b.says("stay");
        let done = h.act(&line("net.netfilter.nf_conntrack_max", "131072", "kept"));
        let said = b.said();
        assert!(done.is_ok() && said.contains("Look here once more after the next start."), "{done:?} {said}");
    }

    #[test]
    fn only_for_now() {
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act(&line("vm.swappiness", "10", "now")), Ok(()));
        assert!(b.said().ends_with("vm.swappiness stays like this until the next start of the PC.\n") && !b.pc.exists(FOLDER));
        assert_eq!(sysctl::ours(&b.pc).len(), 1);
        // the same value for each start, with nothing left to do for the kernel
        assert_eq!(h.act(&line("vm.swappiness", "10", "kept")), Ok(()));
        assert!(!b.said().contains("vm.swappiness = 10\n") && !b.pc.exists(FOR_NOW));
        assert_eq!(file(&b), "# before vm.swappiness = 60|vm.swappiness = 10");
    }

    #[test]
    fn what_could_do_harm_is_tried_out() {
        let b = bench();
        let mut h = b.helper();
        b.says("no");
        assert_eq!(h.act(&line("vm.overcommit_memory", "2", "kept")), Err(ended::STOPPED));
        assert!(b.said().ends_with("vm.overcommit_memory = 2\nIt is 0 again.\n"));
        assert_eq!((b.told(), b.pc.word("/proc/sys/vm/overcommit_memory"), file(&b)), ("@TRIAL 30\n".into(), "0".into(), String::new()));
        b.says("stay");
        assert_eq!(h.act(&line("vm.overcommit_memory", "2", "kept")), Ok(()));
        assert_eq!(file(&b), "# before vm.overcommit_memory = 0|vm.overcommit_memory = 2");
        // there is no way back from this one, so nothing to try out
        b.told();
        assert_eq!(h.act(&line("kernel.modules_disabled", "1", "kept")), Err(WRONG));
        assert_eq!(h.act(&line("kernel.modules_disabled", "1", "now")), Ok(()));
        assert_eq!(b.told(), "");
    }

    /// As in the kernel: of the two, only one counts, and 0 can't be written into the amount.
    fn with_a_pair(b: &Bench) {
        let vm = b.pc.path("/proc/sys/vm");
        b.program(
            "sysctl",
            &format!(
                "cd '{}'; echo \"RAN $2\"; v=${{2#*=}}\ncase $2 in\nvm.dirty_ratio=*) echo $v > dirty_ratio; echo 0 > dirty_bytes;;\nvm.dirty_bytes=0) exit 1;;\nvm.dirty_bytes=*) echo $v > dirty_bytes; echo 0 > dirty_ratio;;\nesac",
                vm.display()
            ),
        );
        b.pc.put("/proc/sys/vm/dirty_ratio", "20\n");
        b.pc.put("/proc/sys/vm/dirty_bytes", "0\n");
    }

    #[test]
    fn of_a_pair_only_one_counts() {
        let b = bench();
        with_a_pair(&b);
        let mut h = b.helper();
        let now = || (b.pc.word("/proc/sys/vm/dirty_ratio"), b.pc.word("/proc/sys/vm/dirty_bytes"));
        let is = |ratio: &str, bytes: &str| (ratio.to_string(), bytes.to_string());
        b.says("stay");
        assert_eq!(h.act(&line("vm.dirty_bytes", "5000000", "kept")), Ok(()));
        assert!(b.said().contains("With it, the kernel has set vm.dirty_ratio to 0.\n"));
        assert_eq!(
            (now(), file(&b).as_str()),
            (is("0", "5000000"), "# before vm.dirty_bytes = 0|# along vm.dirty_bytes = 20|vm.dirty_bytes = 5000000")
        );
        // the other one takes its place, and still knows how both were at first
        b.says("stay");
        assert_eq!(h.act(&line("vm.dirty_ratio", "10", "kept")), Ok(()));
        assert_eq!((now(), file(&b).as_str()), (is("10", "0"), "# before vm.dirty_ratio = 20|# along vm.dirty_ratio = 0|vm.dirty_ratio = 10"));
        b.says("stay");
        assert_eq!(h.act(&line("vm.dirty_bytes", "7000000", "kept")), Ok(()));
        b.said();
        assert_eq!(h.act("kernel back vm.dirty_bytes"), Ok(()));
        assert_eq!((now(), b.said()), (is("20", "0"), "RAN vm.dirty_ratio=20\nvm.dirty_bytes is 0 again.\n".into()));
        // nobody says that it can stay
        b.says("no");
        assert_eq!(h.act(&line("vm.dirty_bytes", "5000000", "now")), Err(ended::STOPPED));
        assert_eq!(now(), is("20", "0"));
    }

    /// A file that says 0 for the one that doesn't count.
    #[test]
    fn a_pair_in_another_file() {
        let b = bench();
        with_a_pair(&b);
        b.pc.put("/usr/lib/sysctl.d/50-x.conf", "vm.dirty_ratio = 10\nvm.dirty_bytes = 0\n");
        let mut h = b.helper();
        b.says("stay");
        assert_eq!(h.act(&line("vm.dirty_bytes", "5000000", "kept")), Ok(()));
        b.said();
        assert_eq!(h.act("kernel back vm.dirty_bytes"), Ok(()));
        assert_eq!((b.pc.word("/proc/sys/vm/dirty_ratio"), b.said()), ("10".into(), "RAN vm.dirty_ratio=10\nvm.dirty_bytes is 0 again.\n".into()));
    }

    /// Here, the kernel takes a 0 for the amount, and then nothing counts.
    #[test]
    fn a_pair_that_takes_a_zero() {
        let b = bench();
        let vm = b.pc.path("/proc/sys/vm");
        let ratio = "vm.overcommit_ratio=*) echo $v > overcommit_ratio; echo 0 > overcommit_kbytes;;";
        let amount = "vm.overcommit_kbytes=*) echo $v > overcommit_kbytes; echo 0 > overcommit_ratio;;";
        b.program("sysctl", &format!("cd '{}'; echo \"RAN $2\"; v=${{2#*=}}\ncase $2 in\n{ratio}\n{amount}\nesac", vm.display()));
        b.pc.put("/proc/sys/vm/overcommit_ratio", "50\n");
        b.pc.put("/proc/sys/vm/overcommit_kbytes", "0\n");
        let mut h = b.helper();
        let now = || (b.pc.word("/proc/sys/vm/overcommit_ratio"), b.pc.word("/proc/sys/vm/overcommit_kbytes"));
        b.says("stay");
        assert_eq!(h.act(&line("vm.overcommit_ratio", "80", "kept")), Ok(()));
        b.said();
        assert_eq!(h.act("kernel back vm.overcommit_ratio"), Ok(()));
        assert_eq!((now(), b.said()), (("50".into(), "0".into()), "RAN vm.overcommit_ratio=50\nvm.overcommit_ratio is 50 again.\n".into()));
        b.says("no");
        assert_eq!(h.act(&line("vm.overcommit_kbytes", "5000000", "now")), Err(ended::STOPPED));
        assert_eq!(now(), ("50".into(), "0".into()));
    }

    /// The kernel hands some settings on to all network cards, which can have had other values.
    #[test]
    fn what_it_changes_for_all_cards_comes_back() {
        let b = bench();
        let conf = b.pc.path("/proc/sys/net/ipv6/conf");
        let put = |card: &str, value: &str| drop(b.pc.put(&format!("/proc/sys/net/ipv6/conf/{card}/disable_ipv6"), format!("{value}\n")));
        for (card, value) in [("all", "0"), ("default", "0"), ("eth0", "0"), ("tun0", "1")] {
            put(card, value);
        }
        b.program("sysctl", &format!("for x in all default eth0 tun0; do echo ${{2#*=}} >'{}'/$x/disable_ipv6; done", conf.display()));
        let mut h = b.helper();
        b.says("no");
        assert_eq!(h.act(&line("net.ipv6.conf.all.disable_ipv6", "1", "now")), Err(ended::STOPPED));
        let now = ["all", "default", "eth0", "tun0"].map(|card| b.pc.word(format!("/proc/sys/net/ipv6/conf/{card}/disable_ipv6")));
        assert_eq!(now, ["0", "0", "0", "1"]);
    }

    #[test]
    fn what_the_kernel_changes_along_comes_back() {
        let b = bench();
        let mut h = b.helper();
        let redirects = b.pc.path("/proc/sys/net/ipv4/conf/all/accept_redirects");
        b.pc.put("/proc/sys/net/ipv4/ip_forward", "0\n");
        b.pc.put("/proc/sys/net/ipv4/conf/all/accept_redirects", "0\n");
        b.program(
            "sysctl",
            &format!(
                "cd '{}'; v=${{2#*=}}; echo $v > ip_forward; echo $((1-v)) > '{}'",
                b.pc.path("/proc/sys/net/ipv4").display(),
                redirects.display()
            ),
        );
        b.says("stay");
        assert_eq!(h.act(&line("net.ipv4.ip_forward", "1", "kept")), Ok(()));
        assert_eq!(h.act("kernel back net.ipv4.ip_forward"), Ok(()));
        assert_eq!((b.pc.word("/proc/sys/net/ipv4/ip_forward"), std::fs::read_to_string(redirects).unwrap()), ("0".into(), "0\n".into()));
    }

    #[test]
    fn another_file_has_the_last_word() {
        let b = bench();
        let mut h = b.helper();
        b.pc.put("/etc/sysctl.d/99-zz.conf", "vm.swappiness = 90\n");
        assert_eq!(h.act(&line("vm.swappiness", "10", "kept")), Err(ended::PARTLY));
        assert!(b.said().contains("/etc/sysctl.d/99-zz.conf sets it again"));
        // and is what it goes back to
        assert_eq!(h.act("kernel back vm.swappiness"), Ok(()));
        assert_eq!(b.pc.word("/proc/sys/vm/swappiness"), "90");
    }

    #[test]
    fn what_is_refused() {
        let b = bench();
        let mut h = b.helper();
        b.pc.put("/proc/sys/kernel/core_pattern", "core\n");
        for bad in [
            line("kernel.core_pattern", "|/home/alex/x", "now"),
            line("vm.gone", "1", "now"),
            line("../vm.swappiness", "1", "now"),
            line("vm.swappiness", "1\nkernel.x = 1", "kept"),
            line("vm.swappiness", "", "kept"),
            line("vm.swappiness", "1", "later"),
            "kernel set vm.swappiness".into(),
            "kernel".into(),
        ] {
            assert_eq!(h.act(&bad), Err(WRONG), "{bad}");
        }
        assert_eq!(h.act(&line("vm.swappiness", "bad", "kept")), Err(ended::FAILED));
        assert!(b.said().ends_with("The kernel didn't take it. It is still 60.\n") && !b.pc.exists(FOLDER));
        // one that this kernel doesn't have can still be taken out of the file
        b.pc.put(
            &format!("{FOLDER}/{FILE}"),
            sysctl::written(&[Ours { place: "vm/gone".into(), before: "1".into(), value: "2".into(), along: None }]),
        );
        assert_eq!(h.act("kernel back vm.gone"), Ok(()));
        assert!(
            b.said().ends_with("This kernel doesn't have vm.gone, so only the line for it is gone.\n") && !b.pc.exists(format!("{FOLDER}/{FILE}"))
        );
        // without the program, the same is done without it
        std::fs::remove_file(b.bin().join("sysctl")).unwrap();
        assert_eq!((h.act(&line("vm.swappiness", "10", "now")), b.pc.word("/proc/sys/vm/swappiness")), (Ok(()), "10".into()));
    }
}
