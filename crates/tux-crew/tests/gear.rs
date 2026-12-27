// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages Power and Drives, on a made-up laptop.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};

const LSBLK: &str = r#"{"blockdevices": [
  {"path":"/dev/nvme0n1","type":"disk","size":4000787030016,"model":"Example SSD","mountpoints":[null],"children":[
    {"path":"/dev/nvme0n1p2","type":"part","size":4000000000000,"fstype":"btrfs","label":"system","mountpoints":["/"],"fsused":1000000000000}]},
  {"path":"/dev/sda","type":"disk","size":64000000000,"model":"Stick","mountpoints":[null],"rm":true,"hotplug":true,"tran":"usb","children":[
    {"path":"/dev/sda1","type":"part","size":32000000000,"fstype":"exfat","label":"PHOTOS","mountpoints":["/run/media/alex/PHOTOS"],"fsused":"1000000000"},
    {"path":"/dev/sda2","type":"part","size":32000000000,"fstype":"crypto_LUKS","mountpoints":[null]}]}]}"#;

fn page(name: &'static str) -> (Rig, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(vec![]));
    let log = asked.clone();
    let mut rig = rig_with(
        |pc| {
            for (file, text) in
                [("type", "Battery"), ("status", "Discharging"), ("capacity", "82"), ("model_name", "X1"), ("charge_control_end_threshold", "100")]
            {
                pc.put(&format!("/sys/class/power_supply/BAT0/{file}"), text);
            }
            pc.put("/etc/fstab", "UUID=1 / btrfs defaults 0 0\n");
            pc.answers(move |cmd| {
                Some(match cmd {
                    ["lsblk", ..] => (0, LSBLK.into()),
                    ["dnf", ..] => (0, "dnf5 version 5.2.0".into()),
                    ["powerprofilesctl", "list"] => (0, "  performance:\n    CpuDriver:\tx\n\n* balanced:\n    CpuDriver:\tx\n".into()),
                    ["powerprofilesctl", ..] | ["powertop" | "udisksctl"] => (0, String::new()),
                    ["smartctl"] if name != "DRIVES WITHOUT" => (0, String::new()),
                    ["udisksctl", _, ..] => {
                        log.lock().unwrap().push(cmd.join(" "));
                        (0, String::new())
                    }
                    _ => return None,
                })
            })
        },
        1120.0,
        1040.0,
    );
    rig.app().go_to(name.strip_suffix(" WITHOUT").unwrap_or(name));
    rig.read("the page has looked", |lines| lines.len() > 3);
    rig.picture("gear1");
    (rig, asked)
}

#[test]
fn power() {
    let (mut rig, _) = page("POWER");
    for line in ["Power profile, balanced", "Battery: X1, 82%, Discharging, Charged to the full"] {
        assert!(rig.lines().iter().any(|l| l.starts_with(line)), "{line} in {:#?}", rig.lines());
    }
    rig.helper.say("look-power", 0, &["@@ consumers", "  0.1%;  8.4;Process;[PID 37] tool", "@@ settings", "NMI watchdog;echo 0"]);
    rig.press("Show the rest, with your password…");
    rig.read("powertop has measured", |lines| lines.iter().any(|l| l.starts_with("tool (37), Wakes the processor 8.4 times each second, 0.1%")));
    rig.picture("gear2");
    rig.idle();
    rig.choose("Battery: X1");
    rig.press("Where charging stops…");
    rig.press("Set it");
    assert!(rig.sees("It stops there already."));
    rig.take("Stop at", "80 %");
    rig.press("Set it");
    rig.asks("Stop charging at 80 %?");
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the helper was asked", |_| helper.asked().contains(&"battery-limit BAT0 80".into()));
    rig.idle();
    rig.choose("Power profile");
    rig.press("Change the profile…");
    rig.take("Profile", "performance: Feels snappier, but uses more power and runs warmer");
    rig.press("Use it");
    rig.asks("Switch the power profile to performance?");
}

#[test]
fn drives() {
    let (mut rig, asked) = page("DRIVES");
    for line in ["Stick (sda)", "PHOTOS (sda1), exfat, 953.7 MB of 29.8 GB in use, /run/media/alex/PHOTOS", "UUID=1, btrfs, defaults, /"] {
        assert!(rig.lines().iter().any(|l| l.starts_with(line)), "{line} in {:#?}", rig.lines());
    }
    rig.choose("system (nvme0n1p2)");
    for name in ["Mount…", "Unmount…", "Remove safely…"] {
        assert!(!rig.can_use(name), "{name}");
    }
    rig.choose("sda2");
    rig.press("Unlock…");
    rig.press("Unlock");
    assert!(rig.sees("Type the password first."));
    rig.write("Password of the drive", "secret word");
    rig.press("Unlock");
    rig.until("it is unlocked", |_| asked.lock().unwrap().iter().any(|c| c == "udisksctl unlock -b /dev/sda2 --key-file /dev/stdin"));
    rig.idle();
    assert!(!rig.output().contains("secret word"));
    rig.choose("Stick (sda), ");
    rig.press("Remove safely…");
    rig.asks("Remove Stick (sda) safely?");
    rig.answer("y");
    rig.read("it is off", |_| true);
    rig.picture("gear3");
    rig.idle();
    let did = asked.lock().unwrap()[1..].to_vec();
    assert_eq!(did, ["udisksctl unmount -b /dev/sda1", "udisksctl info -b /dev/sda", "udisksctl power-off -b /dev/sda"]);
    assert!(rig.output().contains("You can unplug it now."));
}

/// What smartctl says about a drive. now: how much of a test is done.
fn report(now: Option<u32>, ended: &str) -> String {
    let runs = now.map(|n| format!(r#""current_self_test_completion_percent": {n}, "#)).unwrap_or_default();
    let code = u32::from(now.is_some());
    format!(
        r#"{{"power_on_time": {{"hours": 300}}, "nvme_optional_admin_commands": {{"self_test": true}}, "nvme_self_test_log": {{{runs}"current_self_test_operation": {{"value": {code}}}, "table": [{ended}]}}}}"#
    )
}

#[test]
fn the_test_of_a_drive() {
    const WELL: &str = r#"{"self_test_code": {"value": 1}, "self_test_result": {"value": 0}, "power_on_hours": 298}"#;
    let (mut rig, _) = page("DRIVES");
    rig.choose("system (nvme0n1p2)");
    assert!(!rig.can_use("Test the drive…"));
    rig.choose("Example SSD (nvme0n1), 3.6");
    rig.press("Test the drive…");
    rig.picture("selftest1");
    rig.take("Which test", "Long: the whole drive. From ten minutes up to some hours, depending on the drive.");
    rig.press("Start…");
    rig.asks("Test Example SSD (nvme0n1)?");
    assert!(rig.output().contains("Nothing on it changes") && rig.output().contains("Turning the PC off or sleep stops the test."));
    let tells = |rig: &Rig, now, ended| {
        rig.helper.say("look-drives", 0, &["@@ self-test nvme0n1", &report(now, ended), "@@ self-test sda", "{}"]);
    };
    tells(&rig, Some(35), "");
    rig.answer("y");
    rig.read("the test runs", |lines| lines.iter().any(|l| l.starts_with("Example SSD (nvme0n1), A test runs, 35 % done")));
    assert_eq!(rig.helper.asked(), ["self-test long nvme0n1", "look-drives"]); // without another press
    assert!(rig.lines().iter().any(|l| l.starts_with("Stick (sda), Can't test itself")), "{:#?}", rig.lines());
    rig.choose("Stick (sda), Can't");
    assert!(!rig.can_use("Test the drive…"));
    rig.choose("Example SSD (nvme0n1), A test");
    tells(&rig, None, WELL);
    rig.press("Stop the test…");
    rig.asks("Stop the test of Example SSD (nvme0n1)?");
    rig.answer("y");
    rig.read("it has ended", |lines| lines.iter().any(|l| l.starts_with("Example SSD (nvme0n1), The last test went well, 2 hours of use ago")));
    rig.choose("Example SSD (nvme0n1), The last");
    assert!(rig.sees("The last complete test found nothing wrong.") && rig.can_use("Test the drive…") && !rig.can_use("Stop the test…"));
    rig.picture("selftest2");
}

#[test]
fn a_test_needs_a_tool() {
    let (mut rig, _) = page("DRIVES WITHOUT");
    rig.choose("Example SSD (nvme0n1), 3.6");
    rig.press("Test the drive…");
    assert!(rig.sees("Testing a drive needs smartctl: sudo dnf install smartmontools"));
}

#[test]
fn a_program_that_nobody_understands_any_more() {
    let new = Arc::new(Mutex::new(true));
    let is_new = new.clone();
    let mut rig = rig_with(
        |pc| {
            pc.answers(move |cmd| {
                Some(match cmd {
                    ["lsblk", "--version"] => (0, "lsblk from util-linux 9.1\n".into()),
                    ["lsblk", ..] if *is_new.lock().unwrap() => (0, r#"{"drives": [{"place": "/dev/nvme0n1"}]}"#.into()),
                    ["lsblk", ..] => (0, LSBLK.into()),
                    _ => return None,
                })
            })
        },
        1120.0,
        1000.0,
    );
    const SAYS: &str = "Tux Crew doesn't understand what util-linux 9.1 says";
    rig.app().go_to("DRIVES");
    rig.until("the page says so", |app| !crew::odd::at(&app.bridge.pc, "DRIVES").is_empty());
    rig.idle();
    rig.frames(2);
    assert!(rig.sees(SAYS) && rig.can_use("Open the help report"));
    rig.picture("odd");
    rig.app().go_to("POWER");
    rig.frames(2);
    assert!(!rig.sees(SAYS));
    rig.app().go_to("DRIVES");
    rig.idle();
    rig.frames(2);
    *new.lock().unwrap() = false;
    rig.press("Rescan");
    rig.read("the drives are there", |lines| lines.len() > 3);
    assert!(!rig.sees(SAYS));
    *rig.pc.odd.lock().unwrap() =
        [("q".to_string(), crew::pc::Odd { parts: &["DRIVES"], program: "util-linux".into(), ..Default::default() })].into();
    rig.frames(2);
    rig.press("Open the help report");
    rig.frames(2);
    assert_eq!(rig.app().pages.in_view("FIX SOMETHING"), "HELP REPORT");
}
