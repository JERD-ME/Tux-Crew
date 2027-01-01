// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! For the pages Power, Drives, and Date & Time: what only root can see or set there.

use std::path::Path;

use crew_base::{ended, system, text};

use crate::helper::{Helper, Step, WRONG};
use crate::look::{harmless, harmless_lines};
use crate::own::Own;
use crate::pattern::{is_name, is_number};
use crate::run::How;

const BATTERIES: &str = "/sys/class/power_supply";
const TMPFILES: &str = "/etc/tmpfiles.d";
/// Sets the limit again at each start, because the battery forgets it.
const LIMIT_FILE: &str = "tux-crew-battery.conf";
/// How long powertop watches, in seconds.
const WATCH: &str = "10";
/// The parts of its report that say something about programs and settings.
const PARTS: [(&str, &str); 2] = [("Top 10 Power Consumers", "consumers"), ("Software Settings in Need of Tuning", "settings")];

/// look-power: what keeps the processor busy, and settings that save power, as powertop sees them.
pub fn power(h: &mut Helper, _: &[&str]) -> Step {
    if !h.have("powertop") {
        return h.unsupported();
    }
    let folder = match nix::unistd::mkdtemp(&h.pc.path("/run/tux-crew-power.XXXXXX")) {
        Ok(folder) => folder,
        Err(e) => return h.end(ended::FAILED, text::reason(&e.into())),
    };
    let file = folder.join("report.csv");
    let how = How { limit: 90.0, join: true, ends_with_pc: true, ..How::default() };
    let said = h.ask_how(&["powertop", &format!("--csv={}", file.display()), &format!("--time={WATCH}")], how);
    let report = std::fs::read(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir(&folder);
    let report = String::from_utf8_lossy(&harmless(&report)).into_owned();
    if !said.worked() || !report.contains(PARTS[0].0) {
        return h.end(ended::FAILED, "powertop couldn't measure anything on this PC.");
    }
    let mut inside = false;
    for line in report.lines() {
        if line.trim_start().starts_with("*  *  *") {
            let part = PARTS.iter().find(|(title, _)| line.contains(title));
            part.iter().for_each(|(_, name)| h.say(format!("@@ {name}")));
            inside = part.is_some();
        } else if inside && line.contains(';') {
            h.say(line);
        }
    }
    Ok(())
}

/// tlp <ac|bat|start>: the settings for mains power, those for the battery, or whichever fits now.
pub fn tlp(h: &mut Helper, words: &[&str]) -> Step {
    match words {
        [what @ ("ac" | "bat" | "start")] if h.have("tlp") => h.step(&["tlp", what]),
        [_] if !h.have("tlp") => h.unsupported(),
        _ => h.end(WRONG, "Unknown action."),
    }
}

/// battery-limit <name> <50 to 100>: where charging stops. 100 is as it was made.
pub fn battery_limit(h: &mut Helper, words: &[&str]) -> Step {
    let (name, limit) = match words {
        [name, limit] if is_name(name, "", "_-", 40) && is_number(limit, 3) => (*name, limit.parse::<u32>().unwrap_or_default()),
        _ => return h.end(WRONG, "Refused: that isn't a battery."),
    };
    if !(50..=100).contains(&limit) {
        return h.end(WRONG, "Refused: the limit has to be from 50 to 100.");
    }
    let file = format!("{BATTERIES}/{name}/charge_control_end_threshold");
    if !h.pc.exists(&file) {
        return h.end(ended::MISSING, "This battery has no limit that can be set.");
    }
    // some only take one that is above the point where charging begins
    let begins = format!("{BATTERIES}/{name}/charge_control_start_threshold");
    let begun = h.pc.word(&begins).parse::<u32>().ok().filter(|begin| *begin >= limit);
    let begin = begun.map(|_| limit - 5);
    if let Some(begin) = begin {
        let _ = std::fs::write(h.pc.path(&begins), begin.to_string());
    }
    let before = began(h, name).or(begun);
    // the point where charging begins only stays lower when the limit is taken
    let undo = || drop(begun.map(|begun| std::fs::write(h.pc.path(&begins), begun.to_string())));
    if let Err(e) = std::fs::write(h.pc.path(&file), limit.to_string()) {
        undo();
        return h.end(ended::FAILED, text::reason(&e));
    }
    let real = h.pc.word(&file);
    if real != limit.to_string() {
        undo();
        return h.end(ended::FAILED, format!("The battery took {real} % instead."));
    }
    if limit == 100
        && let Some(before) = before
    {
        let _ = std::fs::write(h.pc.path(&begins), before.to_string()); // or it would only begin much later than it did
    }
    let kept = remember(h, name, limit, begin, before);
    h.say(if limit == 100 && kept.is_err() {
        "The battery is charged to the full until the next start. The limit from before couldn't be taken away, so it comes back then.".to_string()
    } else if limit == 100 {
        "The battery is charged to the full again.".to_string()
    } else if kept.is_ok() && system::has_systemd(&h.pc) {
        format!("Charging stops at {limit} %, also after the next start.")
    } else {
        format!("Charging stops at {limit} % until the next start.")
    });
    Ok(())
}

/// Before a line that says where charging began before there was a limit.
const BEGAN: &str = "# began at ";

fn began(h: &Helper, name: &str) -> Option<u32> {
    let text = Own::open(&h.pc, TMPFILES).ok()?.read(LIMIT_FILE).ok()?;
    let row = |line: &str| line.strip_prefix(BEGAN)?.split_once(' ').filter(|(_, whose)| *whose == name)?.0.parse().ok();
    text.lines().find_map(row).filter(|n| *n < 100)
}

/// One file for all batteries, with a line for each limit.
fn remember(h: &Helper, name: &str, limit: u32, begin: Option<u32>, before: Option<u32>) -> std::io::Result<()> {
    if !h.pc.path(TMPFILES).is_dir() {
        // where nothing could be kept, nothing has to be taken away
        return if limit == 100 { Ok(()) } else { Err(std::io::ErrorKind::NotFound.into()) };
    }
    let folder = Own::open(&h.pc, TMPFILES)?;
    let old = folder.read(LIMIT_FILE).unwrap_or_default();
    let mark = format!(" {BATTERIES}/{name}/");
    let end = format!(" {name}");
    let others = |line: &&str| !line.contains(&mark) && line.starts_with("w ") || line.starts_with(BEGAN) && !line.ends_with(&end);
    let begin = begin.or_else(|| {
        let line = old.lines().find(|line| line.contains(&format!("{mark}charge_control_start")))?;
        line.rsplit(' ').next()?.parse().ok().filter(|n| *n < limit)
    });
    let mut lines: Vec<String> = old.lines().filter(others).map(String::from).collect();
    if limit < 100 {
        lines.extend(before.map(|n| format!("{BEGAN}{n} {name}")));
        lines.extend(begin.map(|n| format!("w {BATTERIES}/{name}/charge_control_start_threshold - - - - {n}")));
        lines.push(format!("w {BATTERIES}/{name}/charge_control_end_threshold - - - - {limit}"));
    }
    if lines.is_empty() {
        return if folder.has(LIMIT_FILE) { folder.remove(LIMIT_FILE) } else { Ok(()) };
    }
    folder.put(LIMIT_FILE, 0o644, format!("# Made on the page Power of Tux Crew\n{}\n", lines.join("\n")))
}

/// look-drives: LVM, what is known about open encrypted drives, and how the self-tests of the drives went. Changes nothing.
pub fn drives(h: &mut Helper, _: &[&str]) -> Step {
    let tables: [(&str, &[&str]); 2] = [
        ("Volume groups (vgs)", &["vgs", "--units", "h", "-o", "vg_name,pv_count,lv_count,vg_size,vg_free"]),
        ("Volumes (lvs)", &["lvs", "--units", "h", "-o", "lv_name,vg_name,lv_size,lv_attr,data_percent"]),
    ];
    for (title, cmd) in tables.into_iter().filter(|(_, cmd)| h.have(cmd[0])) {
        let said = h.ask(cmd);
        if said.worked() && !said.lines().is_empty() {
            h.say(format!("@@ {title}"));
            h.out.bytes(&harmless_lines(&said.out));
        }
    }
    if h.have("cryptsetup") && h.have("dmsetup") {
        for row in h.ask(&["dmsetup", "ls", "--target", "crypt"]).lines() {
            let name = row.split_whitespace().next().unwrap_or_default();
            if !is_name(name, "_", "-_.+", 128) || row.starts_with("No devices") {
                continue;
            }
            let said = h.ask(&["cryptsetup", "status", name]);
            h.say(format!("@@ {name} (cryptsetup)"));
            h.out.bytes(&harmless_lines(&said.out));
        }
    }
    if h.have("smartctl") {
        for disk in h.disks() {
            let said = h.ask(&["smartctl", "-j", "-a", &format!("/dev/{disk}")]);
            h.say(format!("@@ self-test {disk}"));
            h.out.bytes(&harmless_lines(&said.out));
        }
    }
    Ok(())
}

/// "2026-12-25 18:30"
fn is_moment(day: &str, time: &str) -> bool {
    let numbers = |text: &str, by: char, lengths: &[usize]| {
        let parts: Vec<&str> = text.split(by).collect();
        parts.len() == lengths.len() && parts.iter().zip(lengths).all(|(part, long)| part.len() == *long && is_number(part, *long))
    };
    numbers(day, '-', &[4, 2, 2]) && numbers(time, ':', &[2, 2])
}

/// time zone <name> | time ntp <on|off> | time set <day> <time>
pub fn time(h: &mut Helper, words: &[&str]) -> Step {
    if !h.have("timedatectl") || !system::has_systemd(&h.pc) {
        return h.unsupported();
    }
    match *words {
        ["zone", zone] => {
            let fine = is_name(zone, "", "/_+-", 60) && !zone.contains("..") && !zone.contains("//");
            if !fine || !Path::new(&h.pc.path("/usr/share/zoneinfo").join(zone)).is_file() {
                return h.end(WRONG, "Refused: that isn't a time zone.");
            }
            h.step(&["timedatectl", "set-timezone", zone])?;
            h.say(format!("The time zone is {zone} now."));
        }
        ["ntp", how @ ("on" | "off")] => {
            h.step(&["timedatectl", "set-ntp", if how == "on" { "true" } else { "false" }])?;
            h.say(if how == "on" { "The clock is set over the network from now on." } else { "The clock isn't set over the network any more." });
        }
        ["set", day, time] if is_moment(day, time) => {
            h.step(&["timedatectl", "set-time", &format!("{day} {time}:00")])?;
            h.say("The clock is set.");
        }
        _ => return h.end(WRONG, "Refused: that isn't a time."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn what_powertop_measured() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("look-power"), Err(ended::MISSING));
        std::fs::create_dir_all(b.pc.path("/run")).unwrap();
        b.program(
            "powertop",
            "while IFS= read -r l; do printf '%s\\n' \"$l\"; done >\"${1#--csv=}\" <<'X'\n *  *  *   System Information   *  *  *\nCPU;x\n *  *  *   Top 10 Power Consumers   *  *  *\n\nUsage;Events/s;Category;Description\n  0.1%;  8.4;Process;[PID 5] a\n@@ x;y\n____\n *  *  *   Processor Idle State Report   *  *  *\na;b\n *  *  *   Software Settings in Need of Tuning   *  *  *\nDescription;Script\nNMI;echo '0' > '/x';\nX",
        );
        b.said();
        assert_eq!(h.act("look-power"), Ok(()));
        assert_eq!(
            b.said(),
            "@@ consumers\nUsage;Events/s;Category;Description\n  0.1%;  8.4;Process;[PID 5] a\n @@ x;y\n@@ settings\nDescription;Script\nNMI;echo '0' > '/x';\n"
        );
        assert_eq!(std::fs::read_dir(b.pc.path("/run")).unwrap().count(), 0);
        b.program("powertop", "exit 1");
        assert_eq!(h.act("look-power"), Err(ended::FAILED));
    }

    #[test]
    fn where_charging_stops() {
        let b = Bench::new();
        let mut h = b.helper();
        let file = "/sys/class/power_supply/BAT0/charge_control_end_threshold";
        assert_eq!(h.act("battery-limit BAT0 80"), Err(ended::MISSING));
        b.pc.put(file, "100");
        b.pc.put("/sys/class/power_supply/BAT0/charge_control_start_threshold", "95");
        std::fs::create_dir_all(b.pc.path("/etc/tmpfiles.d")).unwrap();
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        for bad in ["", " BAT0", " BAT0 49", " BAT0 101", " BAT0 8x", " ../BAT0 80", " BAT0 80 1"] {
            assert_eq!(h.act(&format!("battery-limit{bad}")), Err(WRONG), "{bad}");
        }
        b.said();
        assert_eq!((h.act("battery-limit BAT0 80"), b.said()), (Ok(()), "Charging stops at 80 %, also after the next start.\n".into()));
        let rule = || b.pc.read("/etc/tmpfiles.d/tux-crew-battery.conf");
        assert_eq!(b.pc.word(file), "80");
        assert_eq!(
            rule().unwrap(),
            "# Made on the page Power of Tux Crew\n# began at 95 BAT0\nw /sys/class/power_supply/BAT0/charge_control_start_threshold - - - - 75\nw /sys/class/power_supply/BAT0/charge_control_end_threshold - - - - 80\n"
        );
        // a second limit doesn't forget where it began at first, and the full charge brings that back
        let begins = || b.pc.word("/sys/class/power_supply/BAT0/charge_control_start_threshold");
        assert_eq!((h.act("battery-limit BAT0 90"), begins()), (Ok(()), "75".into()));
        assert!(rule().unwrap().contains("# began at 95 BAT0\n") && rule().unwrap().contains("start_threshold - - - - 75\n"));
        assert_eq!((h.act("battery-limit BAT0 100"), rule(), begins()), (Ok(()), None, "95".into()));
        // a system without this folder has nothing that could bring a limit back
        std::fs::remove_dir_all(b.pc.path("/etc/tmpfiles.d")).unwrap();
        b.said();
        assert_eq!((h.act("battery-limit BAT0 80"), b.said()), (Ok(()), "Charging stops at 80 % until the next start.\n".into()));
        assert_eq!((h.act("battery-limit BAT0 100"), b.said()), (Ok(()), "The battery is charged to the full again.\n".into()));
    }

    #[test]
    fn the_clock() {
        let b = Bench::new();
        let mut h = b.helper();
        b.tells(&["timedatectl"]);
        assert_eq!(h.act("time ntp on"), Err(ended::MISSING)); // no systemd
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        b.pc.put("/usr/share/zoneinfo/America/Chicago", "");
        b.pc.put("/usr/share/zoneinfo/Etc/GMT+5", "");
        for (words, ran) in [
            ("zone America/Chicago", "set-timezone America/Chicago"),
            ("zone Etc/GMT+5", "set-timezone Etc/GMT+5"),
            ("ntp off", "set-ntp false"),
            ("set 2026-12-25 18:30", "set-time 2026-12-25 18:30:00"),
        ] {
            b.said();
            assert_eq!(h.act(&format!("time {words}")), Ok(()), "{words}");
            assert!(b.said().starts_with(&format!("RAN timedatectl {ran}\n")), "{words}");
        }
        for words in [
            "zone Mars/Base",
            "zone ../../etc/passwd",
            "zone",
            "ntp yes",
            "set 2026-12-25",
            "set 26-12-25 18:30",
            "set 2026-12-25 1:30",
            "set --x 18:30",
            "",
        ] {
            assert_eq!(h.act(&format!("time {words}")), Err(WRONG), "{words}");
        }
    }

    #[test]
    fn tlp_and_drives() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!((h.act("tlp bat"), h.act("look-drives")), (Err(ended::MISSING), Ok(())));
        b.tells(&["tlp"]);
        b.program("vgs", "echo '  VG #PV'; echo '  data 1'");
        b.program("lvs", "exit 5");
        b.program("dmsetup", "echo 'home (252:0)'");
        b.program("cryptsetup", "echo \"$2 is active.\"");
        b.said();
        assert_eq!((h.act("tlp bat"), h.act("tlp off")), (Ok(()), Err(WRONG)));
        assert!(b.said().starts_with("RAN tlp bat\n"));
        assert_eq!(h.act("look-drives"), Ok(()));
        assert_eq!(b.said(), "@@ Volume groups (vgs)\n  VG #PV\n  data 1\n@@ home (cryptsetup)\nhome is active.\n");
        b.program("lsblk", "echo 'sda disk'");
        b.program("smartctl", "echo \"{$*}\"; exit 64");
        assert_eq!(h.act("look-drives"), Ok(()));
        assert!(b.said().ends_with("@@ self-test sda\n{-j -a /dev/sda}\n"));
    }
}
