// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Disks: their health, the trim of SSDs and the check of the whole system disk. And what else the hardware can tell only to root.

use std::time::Duration;

use crew_base::{ended, files};
use nix::sys::signal::Signal;

use crate::helper::{Helper, Step, WRONG};
use crate::pattern::is_name;
use crate::run::{How, end_group};
use crate::watch::Why;

impl Helper {
    /// The names of the real disks, such as "sda". What is only in memory or comes from the network isn't among them.
    pub fn disks(&self) -> Vec<String> {
        let said = self.ask(&["lsblk", "-dno", "NAME,TYPE"]);
        let row = |row: &String| {
            let (name, kind) = row.trim().split_once(char::is_whitespace)?;
            let real = kind.trim() == "disk" && !["zram", "loop", "nbd"].iter().any(|n| name.starts_with(n)) && is_name(name, "", "-_!:", 60);
            real.then(|| name.to_string())
        };
        said.lines().iter().filter_map(row).collect()
    }

    pub fn system_is_btrfs(&self) -> bool {
        // the last one counts: it is mounted over the others
        files::mount_table(&self.pc).iter().rfind(|m| m.place.as_os_str() == "/").is_some_and(|m| m.kind == "btrfs")
    }
}

pub fn smart(h: &mut Helper, _: &[&str]) -> Step {
    if !h.have("smartctl") {
        return h.unsupported();
    }
    for disk in h.disks() {
        let said = h.ask(&["smartctl", "-H", &format!("/dev/{disk}")]);
        let is_answer = |line: &String| ["overall-health", "health status"].iter().any(|word| line.to_lowercase().contains(word));
        let answer = said.lines().into_iter().find(is_answer).and_then(|line| Some(line.rsplit_once(':')?.1.trim().to_string()));
        h.say(format!("/dev/{disk}: {}", answer.filter(|a| !a.is_empty()).as_deref().unwrap_or("unknown")));
    }
    Ok(())
}

/// For the System Info page. Only reads: which kernel starts, the board's own list of its parts, and what each disk says about itself.
pub fn hardware(h: &mut Helper, _: &[&str]) -> Step {
    h.say("@@ boot");
    if let Some(version) = crew_base::boot::default_kernel(&h.pc) {
        h.say(version);
    }
    h.say("@@ dmi");
    if h.have("dmidecode") {
        h.out.bytes(&h.ask(&["dmidecode"]).out);
    }
    if h.have("smartctl") {
        for disk in h.disks() {
            h.say(format!("@@ smart {disk}"));
            h.out.bytes(&h.ask(&["smartctl", "-j", "-a", &format!("/dev/{disk}")]).out);
        }
    }
    Ok(())
}

/// self-test <short|long|stop> <drive>: the test that is built into the drive. It only reads, and goes on without the PC's help.
pub fn self_test(h: &mut Helper, words: &[&str]) -> Step {
    let ([what, disk], true) = (words, h.have("smartctl")) else { return h.unsupported() };
    let how: &[&str] = match *what {
        "short" => &["-t", "short"],
        "long" => &["-t", "long"],
        "stop" => &["-X"],
        _ => return h.end(WRONG, "Refused: that isn't a test."),
    };
    if !h.disks().iter().any(|one| one == disk) {
        return h.end(WRONG, "Refused: that isn't a drive of this PC.");
    }
    let drive = format!("/dev/{disk}");
    let said = h.ask(&[&["smartctl"], how, &[&drive]].concat());
    // the higher bits of its exit code tell what is wrong with the drive
    if said.code >= 0 && said.code & 0b111 == 0 {
        h.say(if *what == "stop" { "The test was stopped." } else { "The drive tests itself now." });
        return Ok(());
    }
    let noise = |line: &String| ["smartctl ", "Copyright", "==="].iter().any(|start| line.starts_with(start)) || line.trim().is_empty();
    said.lines().into_iter().filter(|line| !noise(line)).for_each(|line| h.say(line));
    h.end(ended::FAILED, "The drive didn't take that.")
}

/// The energy meter of the processor, in microjoules since some moment in the past.
pub fn energy(h: &mut Helper, _: &[&str]) -> Step {
    for meter in h.pc.list("/sys/class/powercap") {
        if !meter.file_name().is_some_and(|name| name.to_string_lossy().contains("-rapl:")) {
            continue;
        }
        let word = |name: &str| std::fs::read_to_string(meter.join(name)).map(|text| text.trim().to_string());
        if let (Ok(name), Ok(energy)) = (word("name"), word("energy_uj")) {
            h.say(format!("{name} {energy}"));
        }
    }
    Ok(())
}

/// The names in the list of TuneD. Behind a long name, there is no blank before the "-".
fn profiles(list: &str) -> Vec<&str> {
    let name = |line| {
        let rest = str::strip_prefix(line, "- ")?;
        let (name, about) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let about = about.trim_start();
        if about.is_empty() || about.starts_with("- ") { Some(name) } else { name.strip_suffix('-') }
    };
    list.lines().filter_map(name).filter(|name| !name.is_empty()).collect()
}

/// power-profile <name>...: only what TuneD itself lists. It takes several names at once, and mixes them.
pub fn power_profile(h: &mut Helper, words: &[&str]) -> Step {
    if !h.have("tuned-adm") {
        return h.unsupported();
    }
    if words.is_empty() {
        return h.end(WRONG, "Refused: no profile was named.");
    }
    let list = h.ask_how(&["tuned-adm", "list"], How { limit: 20.0, ..How::default() }).text();
    let known = profiles(&list);
    if !words.iter().all(|word| is_name(word, "", "_.+-", 200) && known.contains(word)) {
        return h.end(WRONG, "Refused: TuneD has no profile of that name.");
    }
    let cmd = [&["tuned-adm", "profile"], words].concat();
    for (cmd, limit) in [(&cmd[..], 120.0), (&["tuned-adm", "active"], 20.0)] {
        let said = h.ask_how(cmd, How { join: true, limit, ..How::default() });
        h.out.lines(said.lines());
        if !said.worked() {
            return Err(ended::FAILED);
        }
    }
    Ok(())
}

pub fn trim(h: &mut Helper, _: &[&str]) -> Step {
    h.step_saying(&["systemctl", "enable", "--now", "fstrim.timer"], "The weekly trim is on.")
}

pub fn trim_now(h: &mut Helper, _: &[&str]) -> Step {
    if !h.have("fstrim") {
        return h.unsupported();
    }
    // 64: some of the file systems can't, the others are done
    if matches!(h.run_code(&["fstrim", "-av"]), 0 | 64) { Ok(()) } else { Err(ended::FAILED) }
}

/// Reads all data on the system disk and compares it with its checksums. Can be stopped half way, because it only reads.
pub fn scrub(h: &mut Helper, _: &[&str]) -> Step {
    if !h.system_is_btrfs() || !h.have("btrfs") {
        return h.unsupported();
    }
    let Some(mut child) = h.begin(&["btrfs", "scrub", "start", "-B", "/"]) else { return Err(ended::FAILED) };
    let (code, stopped) = h.watch(
        &mut child,
        Duration::from_secs(9),
        &mut |h, _| {
            let said = h.ask(&["btrfs", "scrub", "status", "/"]);
            h.out.lines(said.lines().iter().filter(|line| line.contains("Time left") || line.contains("Bytes scrubbed")));
        },
        &mut |h, child, why| {
            if why == Why::Gone {
                return false; // the app is closed: let it finish
            }
            let done = h.run(&["btrfs", "scrub", "cancel", "/"]);
            if !done && why == Why::Ending {
                end_group(child, Signal::SIGTERM); // or the PC would wait for it
            }
            done || why == Why::Ending
        },
    );
    if stopped {
        return Err(ended::STOPPED);
    }
    if code == 3 {
        let text = "Needs you: the disk check found damaged data that couldn't be repaired. This command names the files: sudo journalctl -k -g \
                    'checksum error'. Put them back from a backup and look at the disk's health.";
        return h.end(ended::DAMAGED, text);
    }
    let report = h.ask(&["btrfs", "scrub", "status", "/"]).text(); // the scrub itself has printed the same
    if code == 0 && report.contains("Error summary:") && !report.contains("no errors found") {
        let text = "Needs you: the disk check found damaged data. It was repaired from a second copy, but the disk may be failing. Look at its health \
                    and keep a backup.";
        return h.end(ended::DAMAGED, text);
    }
    if code == 0 { Ok(()) } else { Err(ended::FAILED) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn the_test_of_a_drive() {
        let b = Bench::new();
        assert_eq!(b.helper().act("self-test short sda"), Err(ended::MISSING));
        b.program("lsblk", "printf 'sda disk\\nzram0 disk\\nsr0 rom\\n'");
        b.program(
            "smartctl",
            "case \"$*\" in '-t short /dev/sda') echo Testing has begun; exit 64 ;; '-X /dev/sda') exit 0 ;; \
             *) echo 'smartctl 7.5 x'; echo; echo \"Can't start self-test without aborting current test\"; exit 4 ;; esac",
        );
        let mut h = b.helper();
        b.said();
        assert_eq!((h.act("self-test short sda"), b.said()), (Ok(()), "The drive tests itself now.\n".into()));
        assert_eq!((h.act("self-test stop sda"), b.said()), (Ok(()), "The test was stopped.\n".into()));
        let busy = "Can't start self-test without aborting current test\nThe drive didn't take that.\n";
        assert_eq!((h.act("self-test long sda"), b.said()), (Err(ended::FAILED), busy.into()));
        for wrong in ["self-test short sr0", "self-test short zram0", "self-test short ../sda", "self-test erase sda"] {
            assert_eq!(h.act(wrong), Err(WRONG), "{wrong}");
        }
    }

    #[test]
    fn the_weekly_trim() {
        let b = Bench::new();
        let mut h = b.helper();
        b.tells(&["systemctl"]);
        assert_eq!((h.act("trim"), b.said()), (Ok(()), "RAN systemctl enable --now fstrim.timer\nThe weekly trim is on.\n".into()));
        b.program("systemctl", "exit 5");
        assert_eq!((h.act("trim"), b.said()), (Err(ended::FAILED), "".into()));
    }

    #[test]
    fn trim_once() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("trim-now"), Err(ended::MISSING));
        // it ends with 64 when only some of the disks could do it
        for (code, end) in [(0, Ok(())), (64, Ok(())), (32, Err(ended::FAILED)), (3, Err(ended::FAILED))] {
            b.program("fstrim", &format!("[ \"$*\" = -av ] && exit {code}"));
            assert_eq!(h.act("trim-now"), end);
        }
    }

    #[test]
    fn health_of_disks() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("smart"), Err(ended::MISSING));
        assert_eq!((h.act("hardware"), b.said()), (Ok(()), "Not available on this system.\n@@ boot\n@@ dmi\n".into()));
        b.program("lsblk", "printf 'sda  disk\\nzram0 disk\\nsr0 rom\\nnvme0n1 disk\\nloop0 loop\\nnbd1 disk\\nsdb disk\\n'");
        b.program(
            "smartctl",
            "case \"$*\" in '-H /dev/sda') echo; echo 'SMART overall-health self-assessment test result: PASSED' ;; \
             '-H /dev/sdb') echo 'SMART Health Status: FAILING: soon'; exit 8 ;; -j*) echo \"{$3}\" ;; *) exit 2 ;; esac",
        );
        b.program("dmidecode", "echo '# parts'; echo no >&2");
        b.program("grubby", "echo /boot/vmlinuz-6.17.1-300.fc45.x86_64");
        h.pc.put("/usr/lib/modules/6.17.1-300.fc45.x86_64/modules.dep", "");
        assert_eq!((h.act("smart"), b.said()), (Ok(()), "/dev/sda: PASSED\n/dev/nvme0n1: unknown\n/dev/sdb: soon\n".into()));
        assert_eq!(h.act("hardware"), Ok(()));
        let parts = "@@ smart sda\n{/dev/sda}\n@@ smart nvme0n1\n{/dev/nvme0n1}\n@@ smart sdb\n{/dev/sdb}\n";
        assert_eq!(b.said(), format!("@@ boot\n6.17.1-300.fc45.x86_64\n@@ dmi\n# parts\n{parts}"));
    }

    #[test]
    fn energy_of_the_processor() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!((h.act("energy"), b.said()), (Ok(()), "".into()));
        for (folder, name) in [("intel-rapl", "all"), ("intel-rapl:0", "package-0"), ("intel-rapl:0:0", "core"), ("intel-rapl-mmio:0", "package-1")] {
            b.pc.put(&format!("/sys/class/powercap/{folder}/name"), format!("{name}\n"));
            b.pc.put(&format!("/sys/class/powercap/{folder}/energy_uj"), "123\n");
        }
        std::fs::remove_file(b.pc.path("/sys/class/powercap/intel-rapl:0:0/energy_uj")).unwrap();
        assert_eq!((h.act("energy"), b.said()), (Ok(()), "package-0 123\n".into()));
        b.pc.put("/sys/class/powercap/x-rapl:1/name", "package-1");
        b.pc.put("/sys/class/powercap/x-rapl:1/energy_uj", "5");
        assert_eq!((h.act("energy"), b.said()), (Ok(()), "package-0 123\npackage-1 5\n".into()));
    }

    #[test]
    fn only_profiles_that_tuned_lists() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("power-profile balanced"), Err(ended::MISSING));
        b.said();
        b.program(
            "tuned-adm",
            "case \"$1\" in list) printf '%s\\n' 'Available profiles:' '- balanced      - General' '- latency-performance  - Fast - very' '- my-own' \
             '- intel-best_power_efficiency_mode- Intel - epp 70' 'Current active profile: balanced' ;; active) echo 'Current active profile: now' ;; \
             *) echo \"RAN $*\" ;; esac",
        );
        for words in ["balanced", "latency-performance", "my-own", "balanced my-own", "intel-best_power_efficiency_mode"] {
            assert_eq!(h.act(&format!("power-profile {words}")), Ok(()));
            assert_eq!(b.said(), format!("RAN profile {words}\nCurrent active profile: now\n"));
        }
        for words in [
            "nothing",
            "",
            "balance",
            "Available",
            "--help",
            "-",
            "balanced nothing",
            "a.anced",
            "/tmp/x",
            "Fast",
            "Intel",
            "intel-best_power_efficiency_mode-",
            "$(id)",
            "balanced;id",
            "*",
        ] {
            assert_eq!(h.act(&format!("power-profile {words}")), Err(WRONG), "{words}");
            assert!(!b.said().contains("RAN"), "{words}");
        }
        b.program("tuned-adm", "echo RAN; exit 1"); // it doesn't answer
        assert_eq!((h.act("power-profile balanced"), b.said()), (Err(WRONG), "Refused: TuneD has no profile of that name.\n".into()));
    }

    fn with_btrfs(b: &Bench, script: &str) {
        b.pc.put(
            "/proc/self/mountinfo",
            "22 1 0:21 / / rw - ext4 /dev/sda1 rw\n23 1 0:22 /root / rw - btrfs /dev/sda2 rw\n24 1 0:23 / /home rw - ext4 x rw\n",
        );
        b.program("btrfs", script);
    }

    #[test]
    fn a_disk_check() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("scrub"), Err(ended::MISSING)); // ext4
        b.said();
        let errors =
            |fixed, left| format!("Error summary:    csum=2\\n  Corrected:      {fixed}\\n  Uncorrectable:  {left}\\n  Unverified:     0\\n");
        for (code, report, end, says) in [
            (0, "Error summary:    no errors found\\n".to_string(), Ok(()), ""),
            (0, "".into(), Ok(()), ""),
            (1, "".into(), Err(ended::FAILED), ""),
            (3, errors(0, 2), Err(ended::DAMAGED), "couldn't be repaired"), // damaged data is never kept quiet
            (0, errors(2, 0), Err(ended::DAMAGED), "It was repaired from a second copy"),
        ] {
            with_btrfs(&b, &format!("case \"$2\" in start) exit {code} ;; status) printf '{report}' ;; esac"));
            assert_eq!(h.act("scrub"), end);
            let said = b.said();
            assert!(said.contains(says) && said.starts_with("Needs you: ") == !says.is_empty(), "{said}");
        }
    }

    /// A check that goes on until it is cancelled.
    fn long_check(b: &Bench) {
        let pid = b.pc.path("/run/pid").display().to_string();
        with_btrfs(
            b,
            &format!(
                "case \"$2\" in start) echo $$ >{pid}; exec /bin/sleep 30 ;; cancel) until [ -s {pid} ]; do :; done; kill $(/bin/cat {pid}); echo CANCELLED ;; \
                 status) echo 'Time left:   0:01'; echo 'Rate: x' ;; esac"
            ),
        );
    }

    #[test]
    fn a_disk_check_can_be_stopped() {
        let b = Bench::new();
        long_check(&b);
        let mut h = b.helper();
        let begun = std::time::Instant::now();
        b.says("nonsense");
        b.says("cancel");
        assert_eq!(h.act("scrub"), Err(ended::STOPPED));
        assert_eq!(b.said(), "Time left:   0:01\nCANCELLED\n");
        assert!(begun.elapsed().as_secs() < 10);
    }

    #[test]
    fn a_disk_check_ends_with_the_pc() {
        for app_is_there in [true, false] {
            let b = Bench::new();
            long_check(&b);
            let mut h = b.helper();
            if !app_is_there {
                b.leaves(); // which alone lets it go on
            }
            let ending = b.ending();
            let begun = std::time::Instant::now();
            std::thread::scope(|s| {
                s.spawn(move || {
                    std::thread::sleep(Duration::from_millis(700));
                    ending.store(true, std::sync::atomic::Ordering::SeqCst);
                });
                assert_eq!(h.act("scrub"), Err(ended::STOPPED));
            });
            assert!(b.said().ends_with("CANCELLED\n"));
            assert!((600..10_000).contains(&begun.elapsed().as_millis()));
        }
    }
}
