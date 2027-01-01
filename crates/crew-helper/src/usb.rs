// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! USBGuard. Whoever turns it on without a list of what is allowed has no keyboard left, so all that could cut the user off is on trial first.

use std::io;
use std::path::Path;
use std::time::Duration;

use crew_base::text::reason;
use crew_base::usb::{PROGRAM, Rule, Target, UNIT, is_hash};
use crew_base::{base64, disk, ended, names, system};

use crate::helper::{Helper, Step, WRONG};
use crate::look::harmless_lines;
use crate::nft::stays;
use crate::own::Own;

const FOLDER: &str = "/etc/usbguard";
const FILE: &str = "rules.conf";
const SETTINGS: &str = "/etc/usbguard/usbguard-daemon.conf";
/// Starts it whenever a program of the desktop asks for it.
const ASKED: &str = "usbguard-dbus.service";
const DEVICES: &str = "/sys/bus/usb/devices";

fn setting(h: &Helper, name: &str) -> Option<String> {
    let text = h.pc.read(SETTINGS)?;
    text.lines()
        .find_map(|line| Some(line.trim().strip_prefix(name)?.trim_start().strip_prefix('=')?.trim().to_string()))
        .filter(|value| !value.is_empty())
}

/// What stands in the file with the rules. None: there is no such file, and USBGuard doesn't start without it.
fn written(h: &Helper) -> io::Result<Option<String>> {
    match Own::open(&h.pc, FOLDER).and_then(|own| own.read(FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        found => found.map(Some),
    }
}

/// look-usb: is it on, which devices are connected, and what is allowed?
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    h.needs(&[PROGRAM])?;
    let runs = h.systemd_says("is-active", UNIT);
    h.say("@@ state");
    h.say(format!("runs {}", if runs { "yes" } else { "no" }));
    h.say(format!("starts {}", if h.systemd_says("is-enabled", UNIT) { "yes" } else { "no" }));
    h.say(format!("others {}", setting(h, "ImplicitPolicyTarget").unwrap_or_else(|| "block".into())));
    let list = |h: &Helper, name: &str, words: &[&str]| {
        let said = h.ask(&[&[PROGRAM], words].concat());
        h.say(if said.worked() { name } else { "@@ silent" });
        h.out.bytes(&harmless_lines(&said.out));
    };
    if runs {
        list(h, "@@ devices", &["list-devices"]);
        list(h, "@@ rules", &["list-rules"]);
        return Ok(());
    }
    list(h, "@@ connected", &["generate-policy", "--no-ports-sn"]);
    match written(h) {
        Ok(text) => {
            h.say("@@ rules");
            h.out.bytes(&harmless_lines(text.unwrap_or_default().as_bytes()));
        }
        Err(_) => h.say("@@ unreadable"),
    }
    Ok(())
}

/// usb on | usb off | usb device <number> <hash> <allow|block> <once|always> | usb forget <number> <rule>
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&[PROGRAM])?;
    if !system::has_systemd(&h.pc) {
        return h.unsupported();
    }
    match *words {
        ["on"] => on(h),
        ["off"] => off(h),
        ["device", number, hash, what @ ("allow" | "block"), how @ ("once" | "always")] if is_number(number) && is_hash(hash) => {
            device(h, number, hash, what == "allow", how == "always")
        }
        ["forget", number, rule] if is_number(number) => forget(h, number, rule),
        _ => h.unsupported(),
    }
}

fn is_number(text: &str) -> bool {
    (1..=6).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

fn rules(h: &Helper, words: &[&str]) -> Vec<Rule> {
    h.ask(&[&[PROGRAM], words].concat()).text().lines().filter_map(Rule::of).collect()
}

/// USBGuard leaves devices blocked when it ends, so they are let in here, each behind the one that it is connected to.
fn release(h: &Helper) {
    for _ in 0..5 {
        let mut some = false;
        for path in h.pc.list(DEVICES) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if name.starts_with("usb") {
                let _ = std::fs::write(path.join("authorized_default"), "1");
            }
            let file = path.join("authorized");
            if !name.contains(':') && std::fs::read_to_string(&file).is_ok_and(|text| text.trim() == "0") {
                some |= std::fs::write(&file, "1").is_ok();
            }
        }
        if !some {
            break;
        }
        std::thread::sleep(Duration::from_millis(400)); // what is connected to it shows up now
    }
}

fn stop(h: &Helper) -> bool {
    let has = |unit: &str| ["/usr/lib/systemd/system", "/lib/systemd/system"].iter().any(|folder| h.pc.exists(format!("{folder}/{unit}")));
    let units: Vec<&str> = [ASKED, UNIT].into_iter().filter(|unit| *unit == UNIT || has(unit)).collect();
    let done = h.run(&[&["systemctl", "disable", "--now"], &units[..]].concat());
    release(h);
    done
}

fn keep(h: &Helper, text: &str) -> Step {
    let path = Path::new(FOLDER).join(FILE);
    h.spare(&[&path])?;
    let done = Own::open(&h.pc, FOLDER).and_then(|own| if own.has(FILE) { own.replace(FILE, text) } else { own.put(FILE, 0o600, text) });
    done.or_else(|e| h.end(ended::FAILED, format!("{}: {}", path.display(), reason(&e))))?;
    if h.have("restorecon") {
        h.ask(&["restorecon", &path.display().to_string()]); // SELinux knows this file by a label of its own
    }
    Ok(())
}

/// The rules as they were before, or no file where there was none.
fn as_before(h: &Helper, before: Option<&str>) -> Step {
    let Some(text) = before else {
        let gone = Own::open(&h.pc, FOLDER).and_then(|own| own.remove(FILE));
        return match gone {
            Err(e) if e.kind() != io::ErrorKind::NotFound => h.end(ended::FAILED, format!("{FOLDER}/{FILE}: {}", reason(&e))),
            _ => Ok(()),
        };
    };
    keep(h, text)
}

/// These rules, and one for each connected device that they don't let in yet. Each: a new rule, one that only held at one place,
/// or a rule that blocks it, which stays.
fn with_rules_for(text: &str, present: &[Rule]) -> (String, Vec<(Said, String)>) {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let mut said = vec![];
    for device in present {
        let hash = device.text("hash");
        let about: Vec<(usize, Rule)> = lines.iter().enumerate().filter_map(|(n, line)| Some((n, Rule::of(line)?))).collect();
        let about: Vec<(usize, Rule)> = about.into_iter().filter(|(_, rule)| rule.text("hash") == hash).collect();
        let what = if about.iter().any(|(_, rule)| rule.target != Target::Allow) {
            Said::Blocked
        } else if about.iter().any(|(_, rule)| rule.lets_in(device)) {
            continue;
        } else if about.is_empty() {
            // two that are the same in all they say need only one rule, and USBGuard can't change one that is there twice
            lines.push(device.lasting());
            Said::New
        } else {
            // a second rule next to the one that is there would stand in the way in the same manner
            lines[about[0].0] = device.lasting();
            for (n, _) in about[1..].iter().rev() {
                lines.remove(*n);
            }
            Said::Wider
        };
        said.push((what, format!("{} {}", device.text("id"), device.text("name"))));
    }
    (lines.iter().map(|line| format!("{line}\n")).collect(), said)
}

#[derive(Debug, PartialEq)]
enum Said {
    New,
    Wider,
    Blocked,
}

fn on(h: &mut Helper) -> Step {
    if h.systemd_says("is-active", UNIT) {
        return h.step(&["systemctl", "enable", UNIT]);
    }
    if setting(h, "RuleFile").is_none_or(|file| Path::new(&file) != Path::new(FOLDER).join(FILE)) {
        return h.end(ended::MISSING, format!("{SETTINGS} doesn't name {FOLDER}/{FILE} as the file for the rules. Turn USBGuard on by hand."));
    }
    let present = rules(h, &["generate-policy", "--no-ports-sn"]);
    if present.is_empty() {
        return h.end(ended::FAILED, "USBGuard can't list the USB devices of this PC, so it stays off. Nothing has changed.");
    }
    let before = match written(h) {
        Ok(text) => text,
        Err(e) => {
            let why = format!("The rules in {FOLDER}/{FILE} can't be read: {}. USBGuard stays off, and nothing has changed.", reason(&e));
            return h.end(ended::FAILED, why);
        }
    };
    let (text, said) = with_rules_for(before.as_deref().unwrap_or_default(), &present);
    for (what, name) in &said {
        h.say(match what {
            Said::New => format!("Allowed: {name}"),
            Said::Wider => format!("Allowed: {name}. Its rule only held at one place, and now holds wherever it is plugged in."),
            Said::Blocked => format!("A rule in {FOLDER}/{FILE} blocks this one: {name}. The rule stays, and the device is blocked from now on."),
        });
    }
    if said.iter().any(|(what, _)| *what != Said::Blocked) {
        keep(h, &text)?;
        h.say(format!("Written: {FOLDER}/{FILE}"));
    }
    if !h.run(&["systemctl", "start", UNIT]) {
        h.show(&["journalctl", "-u", UNIT, "-b", "-q", "--no-pager", "--no-hostname", "-n", "10"]);
        stop(h);
        as_before(h, before.as_deref())?;
        return h.end(ended::FAILED, "USBGuard didn't start. What stands above says why. The USB devices work as before.");
    }
    std::thread::sleep(Duration::from_millis(if h.pc.made_up() { 0 } else { 1500 }));
    for rule in rules(h, &["list-devices"]).iter().filter(|rule| rule.target != Target::Allow) {
        h.say(format!("Blocked: {} {}", rule.text("id"), rule.text("name")));
    }
    if !stays(h) {
        stop(h);
        as_before(h, before.as_deref())?;
        return h.end(ended::STOPPED, format!("Without a yes, {} turned USBGuard off again. The USB devices work as before.", names::NAME));
    }
    h.step(&["systemctl", "enable", UNIT])?;
    h.say("From now on, a new USB device only works once you allow it here.");
    Ok(())
}

fn off(h: &mut Helper) -> Step {
    if !stop(h) {
        return Err(ended::FAILED);
    }
    h.say("Every USB device works again as soon as it is plugged in. The rules are kept.");
    // the kernel has let go of those
    if setting(h, "ImplicitPolicyTarget").as_deref() == Some("reject")
        || written(h).is_ok_and(|text| text.unwrap_or_default().lines().any(|line| line.starts_with("reject")))
    {
        h.say("What was rejected until now has to be plugged in once more.");
    }
    Ok(())
}

/// The drive at this port, if something on it is in use.
fn used_at(h: &Helper, port: &str) -> Option<String> {
    let is_there = |drive: &str| {
        let way = std::fs::canonicalize(h.pc.path("/sys/block").join(drive)).unwrap_or_default();
        !port.is_empty() && way.components().any(|part| part.as_os_str() == port)
    };
    let used = |one: &disk::Disk| {
        !one.places.is_empty() || matches!(one.no, Some(disk::No::Used(_) | disk::No::Swap | disk::No::Held(_) | disk::No::Raid(_)))
    };
    disk::all(&h.pc).into_iter().find(|one| is_there(&one.drive) && used(one)).map(|one| one.name)
}

/// Lets a device in again, and those behind it that were allowed before: for USBGuard they are new.
fn back(h: &mut Helper, number: &str, before: &[Rule]) -> Step {
    h.step(&[PROGRAM, "allow-device", number])?;
    let allowed = |one: &Rule| before.iter().any(|old| old.target == Target::Allow && old.text("hash") == one.text("hash"));
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(if h.pc.made_up() { 0 } else { 1000 }));
        for one in rules(h, &["list-devices"]).iter().filter(|one| one.target != Target::Allow && allowed(one)) {
            h.run(&[PROGRAM, "allow-device", &one.number.unwrap_or(0).to_string()]);
        }
    }
    Ok(())
}

/// The numbers begin anew with each start, so the hash says which device is meant.
fn device(h: &mut Helper, number: &str, hash: &str, allow: bool, always: bool) -> Step {
    let all = rules(h, &["list-devices"]);
    let found = all.iter().find(|rule| rule.number == number.parse().ok() && rule.text("hash") == hash);
    let Some(found) = found else { return h.end(ended::MISSING, "This device isn't connected any more.") };
    if !allow && found.is_controller() {
        return h.end(WRONG, "Refused: all other USB devices are connected to this one.");
    }
    let used = if allow { None } else { used_at(h, &found.text("via-port")) };
    if let Some(drive) = used {
        return h.end(WRONG, format!("Refused: something on its drive {drive} is in use. Take the drive out of use first."));
    }
    let what = if allow { "allow-device" } else { "block-device" };
    if !allow && found.is_needed() && found.target == Target::Allow {
        h.step(&[PROGRAM, what, number])?;
        if !stays(h) {
            back(h, number, &all)?;
            return h.end(ended::STOPPED, format!("Without a yes, {} allowed the device again.", names::NAME));
        }
        return if always { h.step(&[PROGRAM, what, "--permanent", number]) } else { Ok(()) };
    }
    if always { h.step(&[PROGRAM, what, "--permanent", number]) } else { h.step(&[PROGRAM, what, number]) }
}

fn forget(h: &mut Helper, number: &str, rule: &str) -> Step {
    let line = base64::decode(rule).and_then(|line| String::from_utf8(line).ok());
    let Some(rule) = line.as_deref().and_then(Rule::of) else { return h.unsupported() };
    let found = rules(h, &["list-rules"]).into_iter().find(|one| one.number == number.parse().ok());
    if found.is_none_or(|one| one.line() != rule.line()) {
        return h.end(ended::MISSING, "This rule isn't there any more, or it has changed.");
    }
    if rule.target == Target::Allow && rules(h, &["list-devices"]).iter().any(|device| rule.could_be(device)) {
        return h.end(WRONG, "Refused: this rule lets in a device that is connected now. Without it, the device would be blocked at the next start.");
    }
    h.step(&[PROGRAM, "remove-rule", number])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const HUB: &str = r#"allow id 1d6b:0002 serial "0000:00:06.0" name "xHCI Host Controller" hash "ZZtycF8IRsssMSsccSwNooehxwmeedWqQnJbm1Z9gF8=" parent-hash "Xo=" via-port "usb1" with-interface 09:00:00"#;
    const KEYS: &str = r#"allow id 0627:0001 serial "" name "Keyboard" hash "TOmcfaFkl1i4MGqFHXPNnQk5aQXqWxKRmrjAoT0cNEI=" parent-hash "Yo=" via-port "1-1" with-interface 03:01:01"#;
    const HASH: &str = "TOmcfaFkl1i4MGqFHXPNnQk5aQXqWxKRmrjAoT0cNEI=";

    fn bench(runs: bool) -> Bench {
        let b = Bench::new();
        b.pc.put("/run/systemd/system/x", "");
        b.pc.put("/etc/usbguard/usbguard-daemon.conf", "#RuleFile=/x\nRuleFile=/etc/usbguard/rules.conf\nImplicitPolicyTarget=block\n");
        b.pc.put("/etc/usbguard/rules.conf", "");
        b.program(
            "systemctl",
            &format!("case \"$1\" in is-active) exit {};; is-enabled) exit 1;; esac; echo \"RAN systemctl $*\"", i32::from(!runs)),
        );
        let lists =
            format!("generate-policy) /bin/cat <<'E'\n{HUB}\n{KEYS}\nE\n;; list-devices|list-rules) /bin/cat <<'E'\n1: {HUB}\n2: {KEYS}\nE\n;;");
        b.program(PROGRAM, &format!("case \"$1\" in {lists} *) echo \"RAN usbguard $*\";; esac"));
        b
    }

    #[test]
    fn on_with_what_is_connected() {
        let b = bench(false);
        let mut h = b.helper();
        b.says("stay");
        assert_eq!(h.act("usb on"), Ok(()));
        let text = b.pc.read("/etc/usbguard/rules.conf").unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.contains("allow id 0627:0001 serial \"\" name \"Keyboard\" hash \"TOmc") && !text.contains("parent-hash"), "{text}");
        let said = b.said();
        assert!(
            said.find("start usbguard").unwrap() < said.find("enable usbguard").unwrap() && said.contains("Allowed: 0627:0001 Keyboard\n"),
            "{said}"
        );
        assert!(b.told().contains("TRIAL"));
        // a second time, nothing is written twice
        b.says("stay");
        assert_eq!(h.act("usb on"), Ok(()));
        assert_eq!(b.pc.read("/etc/usbguard/rules.conf").unwrap(), text);
    }

    #[test]
    fn without_a_yes_all_is_as_before() {
        let b = bench(false);
        b.pc.put("/etc/usbguard/rules.conf", "allow 1234:5678\n");
        b.pc.put("/sys/bus/usb/devices/usb1/authorized", "0\n");
        b.pc.put("/sys/bus/usb/devices/usb1/authorized_default", "0\n");
        b.pc.put("/sys/bus/usb/devices/1-1/authorized", "0\n");
        b.pc.put("/sys/bus/usb/devices/1-1:1.0/authorized", "0\n");
        let mut h = b.helper();
        b.says("back");
        assert_eq!(h.act("usb on"), Err(ended::STOPPED));
        assert_eq!(b.pc.read("/etc/usbguard/rules.conf").unwrap(), "allow 1234:5678\n");
        assert!(b.said().contains("RAN systemctl disable --now usbguard.service"));
        let is = |name: &str| b.pc.word(format!("/sys/bus/usb/devices/{name}"));
        assert_eq!([is("usb1/authorized"), is("usb1/authorized_default"), is("1-1/authorized"), is("1-1:1.0/authorized")], ["1", "1", "1", "0"]);
    }

    /// What "always" and USBGuard's own list write names the hub or the port, and a keyboard is plugged in somewhere else one day.
    #[test]
    fn rules_that_only_hold_at_one_place() {
        let all = |text: &str| {
            let b = bench(false);
            b.pc.put("/etc/usbguard/rules.conf", text);
            let mut h = b.helper();
            b.says("stay");
            assert_eq!(h.act("usb on"), Ok(()));
            (b.pc.read("/etc/usbguard/rules.conf").unwrap(), b.said())
        };
        let hub = Rule::of(HUB).unwrap().lasting();
        let keys = Rule::of(KEYS).unwrap().lasting();
        // at another hub, or at another port, and both rules are about the same keyboard
        let old = KEYS.replace("\"Yo=\"", "\"Other=\"");
        let port = KEYS.replace("1-1", "2-4");
        let (text, said) = all(&format!("# mine\n{old}\n{hub}\n{port}\n"));
        assert_eq!(text, format!("# mine\n{keys}\n{hub}\n"));
        assert!(said.contains("Allowed: 0627:0001 Keyboard. Its rule only held at one place"), "{said}");
        // where it is now, it is allowed already
        let (text, said) = all(&format!("{KEYS}\n{hub}\n"));
        assert!(text == format!("{KEYS}\n{hub}\n") && !said.contains("Allowed: "), "{said}");
        // somebody doesn't want it
        let no = KEYS.replace("allow id", "block id");
        let (text, said) = all(&format!("{no}\n{hub}\n"));
        assert!(text == format!("{no}\n{hub}\n") && said.contains("blocks this one: 0627:0001 Keyboard. The rule stays"), "{said}");
    }

    /// With an empty file, USBGuard would block everything if something started it later. Without one, it doesn't start.
    #[test]
    fn no_rules_before_and_none_after() {
        let b = bench(false);
        std::fs::remove_file(b.pc.path("/etc/usbguard/rules.conf")).unwrap();
        let mut h = b.helper();
        b.says("back");
        assert_eq!(h.act("usb on"), Err(ended::STOPPED));
        assert!(!b.pc.exists("/etc/usbguard/rules.conf"));
        // it doesn't read this file at all
        for settings in ["#RuleFile=/etc/usbguard/rules.conf\n", "RuleFile=/etc/usbguard/more.conf\n"] {
            b.pc.put("/etc/usbguard/usbguard-daemon.conf", settings);
            b.said();
            assert_eq!(b.helper().act("usb on"), Err(ended::MISSING));
            assert!(b.said().contains("doesn't name /etc/usbguard/rules.conf as the file for the rules"));
        }
    }

    #[test]
    fn devices_and_rules() {
        let b = bench(true);
        let mut h = b.helper();
        assert_eq!(h.act(&format!("usb device 2 {HASH} allow always")), Ok(()));
        assert!(b.said().ends_with("RAN usbguard allow-device --permanent 2\n"));
        b.says("stay");
        assert_eq!(h.act(&format!("usb device 2 {HASH} block always")), Ok(()));
        assert!(b.said().ends_with("RAN usbguard block-device 2\nRAN usbguard block-device --permanent 2\n"));
        b.says("no");
        assert_eq!(h.act(&format!("usb device 2 {HASH} block once")), Err(ended::STOPPED));
        assert!(b.said().contains("RAN usbguard block-device 2\nRAN usbguard allow-device 2\n"));
        // another device has the number now, the main one, or none
        assert_eq!(h.act(&format!("usb device 1 {HASH} block once")), Err(ended::MISSING));
        assert_eq!(h.act("usb device 1 ZZtycF8IRsssMSsccSwNooehxwmeedWqQnJbm1Z9gF8= block once"), Err(WRONG));
        assert_eq!(h.act("usb device x y allow once"), Err(ended::MISSING));
        // what lets a device in that is connected stays, however it is written
        let forget = |number: u32, rule: &str| format!("usb forget {number} {}", base64::encode(rule.as_bytes()));
        assert_eq!(h.act(&forget(2, KEYS)), Err(WRONG));
        assert_eq!(h.act(&forget(1, KEYS)), Err(ended::MISSING));
        let (any, old) = ("allow with-interface one-of { 03:00:01 03:01:01 }", "allow id 1234:5678");
        b.program(
            PROGRAM,
            &format!(
                "case \"$1\" in list-devices) echo '2: {KEYS}';; list-rules) echo '3: {any}'; echo '4: {old}';; *) echo \"RAN usbguard $*\";; esac"
            ),
        );
        assert_eq!(h.act(&forget(3, any)), Err(WRONG));
        b.said();
        assert_eq!(h.act(&forget(4, old)), Ok(()));
        assert!(b.said().ends_with("RAN usbguard remove-rule 4\n"));
    }

    #[test]
    fn a_drive_that_is_in_use() {
        let b = bench(true);
        let stick = format!(r#"allow id 1234:5678 serial "" name "Stick" hash "{HASH}" via-port "1-1" with-interface 08:06:50"#);
        b.program(PROGRAM, &format!("case \"$1\" in list-devices) echo '7: {stick}';; *) echo \"RAN usbguard $*\";; esac"));
        let real = "/sys/devices/pci0000:00/usb1/1-1/1-1:1.0/host0/block/sdb";
        for (file, text) in [("size", "2000000\n"), ("dev", "8:16\n"), ("sdb1/partition", "1\n"), ("sdb1/size", "1999000\n"), ("sdb1/dev", "8:17\n")]
        {
            b.pc.put(&format!("{real}/{file}"), text);
        }
        b.link("/sys/block/sdb", b.pc.path(real));
        b.pc.put("/proc/self/mountinfo", "30 1 8:17 / / rw - ext4 /dev/sdb1 rw\n");
        let act = format!("usb device 7 {HASH} block always");
        assert_eq!(b.helper().act(&act), Err(WRONG));
        let said = b.said();
        assert!(said.contains("something on its drive sdb") && !said.contains("RAN"), "{said}");
        b.pc.put("/proc/self/mountinfo", "30 1 8:1 / / rw - ext4 /dev/sda1 rw\n");
        assert_eq!(b.helper().act(&act), Ok(()), "{}", b.said());
    }

    /// Behind a hub, everything is new to USBGuard after that.
    #[test]
    fn what_was_behind_it_comes_back_too() {
        let b = bench(true);
        let hub = format!(r#"id 1234:0001 name "Hub" hash "{}" via-port "1-1" with-interface 09:00:00"#, "H".repeat(44));
        let keys = KEYS.strip_prefix("allow ").unwrap();
        let state = b.pc.path("/hub");
        let lists = format!(
            "list-devices) if [ -e {0} ]; then printf '5: allow %s\\n9: block %s\\n' '{hub}' '{keys}'; else printf '5: allow %s\\n6: allow %s\\n' '{hub}' '{keys}'; fi;;",
            state.display()
        );
        b.program(PROGRAM, &format!("case \"$1\" in {lists} block-device) : > {};; *) echo \"RAN usbguard $*\";; esac", state.display()));
        let mut h = b.helper();
        b.says("no");
        assert_eq!(h.act(&format!("usb device 5 {} block once", "H".repeat(44))), Err(ended::STOPPED));
        let said = b.said();
        assert!(said.contains("RAN usbguard allow-device 5\n") && said.contains("RAN usbguard allow-device 9\n"), "{said}");
    }

    #[test]
    fn rules_that_cannot_be_read_stay() {
        let b = bench(false);
        b.pc.put("/etc/usbguard/dots.conf", "allow 1234:5678\n");
        std::fs::remove_file(b.pc.path("/etc/usbguard/rules.conf")).unwrap();
        b.link("/etc/usbguard/rules.conf", "dots.conf");
        let mut h = b.helper();
        b.says("stay");
        assert_eq!(h.act("usb on"), Err(ended::FAILED));
        assert!(b.pc.path("/etc/usbguard/rules.conf").is_symlink() && !b.said().contains("RAN"));
        assert_eq!(b.helper().act("look-usb"), Ok(()));
        assert!(b.said().ends_with("@@ unreadable\n"));
    }

    #[test]
    fn what_is_shown() {
        let b = bench(true);
        assert_eq!(b.helper().act("look-usb"), Ok(()));
        let said = b.said();
        assert!(
            said.starts_with("@@ state\nruns yes\nstarts no\nothers block\n@@ devices\n1: allow id 1d6b") && said.contains("\n@@ rules\n1: allow"),
            "{said}"
        );
        let b = bench(false);
        b.pc.put("/etc/usbguard/rules.conf", "# x\nallow 1234:5678"); // no end of the line, and what comes next begins one anyway
        assert_eq!(b.helper().act("look-usb"), Ok(()));
        let said = b.said();
        assert!(
            said.contains("runs no\n") && said.contains("\n@@ connected\nallow id 1d6b") && said.ends_with("@@ rules\n# x\nallow 1234:5678\n"),
            "{said}"
        );
        b.program(PROGRAM, "exit 1");
        assert_eq!(b.helper().act("look-usb"), Ok(()));
        assert!(b.said().contains("\n@@ silent\n"));
    }
}
