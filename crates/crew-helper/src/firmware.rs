// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! New firmware for the devices in the PC, through fwupd.

use crew_base::ended;
use serde_json::Value;

use crate::helper::{CHANGED, Helper, List, Step};

/// One device that can get another version.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    id: String,
    name: String,
    old: String,
    new: String,
    /// Why a person has to be there. fwupdmgr -y skips its own warnings, so they are looked at here.
    why: Option<String>,
    restart: bool,
}

fn word(of: &Value, name: &str) -> String {
    of.get(name).and_then(Value::as_str).unwrap_or_default().trim().replace('|', "/")
}

fn words(of: &Value, name: &str) -> Vec<String> {
    of.get(name).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

/// Is one of these names used anywhere in it?
fn has_any(of: &Value, names: &[&str]) -> bool {
    match of {
        Value::Object(fields) => fields.iter().any(|(name, value)| names.contains(&&name[..]) || has_any(value, names)),
        Value::Array(all) => all.iter().any(|value| has_any(value, names)),
        _ => false,
    }
}

/// sealed: the encryption of a disk trusts the firmware that is there now.
fn update(device: &Value, sealed: bool) -> Option<Update> {
    let release = device.get("Releases")?.get(0)?; // the newest one
    let (id, new) = (word(device, "DeviceId"), word(release, "Version"));
    if id.is_empty() || new.is_empty() {
        return None;
    }
    let (flags, problems) = (words(device, "Flags"), words(device, "Problems"));
    let about: Vec<String> = [words(release, "Flags"), words(release, "TrustFlags")].concat();
    let is = |name: &str| flags.iter().any(|f| f == name);
    let odd = ["is-downgrade", "blocked-version", "blocked-approval", "is-alternate-branch", "is-community"];
    let asks = || has_any(device, &["UpdateMessage", "UpdateImage", "DetachCaption", "DetachImage"]);
    let why = if is("affects-fde") {
        Some("it changes the BIOS, and an encrypted disk may ask for its recovery key afterwards".into())
    } else if sealed && word(device, "Plugin").contains("uefi") {
        Some("the disk encryption trusts the current firmware and may ask for its recovery key afterwards".into())
    } else if is("needs-bootloader") || asks() {
        Some("you have to do something on the device itself".into())
    } else if !problems.is_empty() {
        Some(format!("the device is not ready ({})", problems.join(", ")))
    } else if is("locked") {
        Some("the device is not ready".into())
    } else if is("emulated") || is("only-explicit-updates") {
        Some("the maker wants it to be installed on purpose".into())
    } else if !about.iter().any(|f| f == "trusted-payload") {
        Some("its signature could not be confirmed".into())
    } else if about.iter().any(|f| odd.contains(&&f[..])) {
        Some("it is not a normal update".into())
    } else {
        None
    };
    Some(Update { id, name: word(device, "Name"), old: word(device, "Version"), new, why, restart: is("needs-reboot") || is("needs-shutdown") })
}

/// None: this isn't what fwupd says.
fn updates(text: &str, sealed: bool) -> Option<Vec<Update>> {
    let all: Value = serde_json::from_str(text).ok()?;
    Some(all.get("Devices")?.as_array()?.iter().filter_map(|device| update(device, sealed)).collect())
}

pub fn preview(h: &mut Helper, _: &[&str]) -> Step {
    h.shown.take("firmware");
    if !h.have("fwupdmgr") {
        return h.unsupported();
    }
    h.ask(&["fwupdmgr", "refresh"]); // says no when it did so recently
    let found = there(h)?;
    for u in &found {
        let note = u.why.as_ref().map(|why| format!(". Note: {why}")).unwrap_or_default();
        h.say(format!("{}: {} to {}{note}", u.name, u.old, u.new));
    }
    h.shown.put("firmware", List::Firmware(found));
    Ok(())
}

/// What fwupd would install now.
fn there(h: &Helper) -> Result<Vec<Update>, i32> {
    let said = h.ask(&["fwupdmgr", "get-updates", "--no-metadata-check", "--json"]);
    let disks = h.ask(&["lsblk", "-no", "FSTYPE"]);
    let named = ["/etc/crypttab", "/proc/cmdline"].iter().any(|file| h.pc.read(file).is_some_and(|text| text.contains("tpm2")));
    let clevis = h.have("clevis") && disks.text().contains("crypto_LUKS"); // it writes nowhere that it uses the chip
    let sealed = named || clevis || !disks.worked() || disks.text().contains("BitLocker");
    let found = match said.code {
        0 => updates(&said.text(), sealed),
        2 => Some(vec![]), // nothing to do
        _ => None,
    };
    found.map_or_else(|| h.end(ended::FAILED, "The firmware service didn't answer."), Ok)
}

impl Helper {
    pub fn on_battery(&self) -> bool {
        crew_base::system::on_battery(&self.pc)
    }
}

/// Installs what was listed. alone: with nobody there, so only what needs nobody.
pub fn install(h: &mut Helper, alone: bool) -> Step {
    let List::Firmware(found) = h.approved("firmware")? else { return Err(CHANGED) };
    if h.on_battery() {
        let text = "Needs you: no firmware was installed, because the PC runs on battery. Plug in the charger first.";
        return h.end(ended::HELD, text);
    }
    // it takes the newest one that it knows, and it can have heard of another one since then
    if !found.is_empty() && there(h)? != found {
        return h.end(CHANGED, "Stopped: the list changed since you approved it. Nothing was installed. Try again to see the new list.");
    }
    let (mut end, mut did, mut held, mut waiting) = (Ok(()), false, false, false);
    for u in found.iter().filter(|u| u.id.len() == 40 && u.id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))) {
        if let Some(why) = u.why.as_ref().filter(|_| alone) {
            h.say(format!("Needs you: firmware for {} ({} to {}) was not installed, because {why}.", u.name, u.old, u.new));
            held = true;
            continue;
        }
        h.say(format!("Installing firmware for {}: {} to {}", u.name, u.old, u.new));
        if h.run(&["fwupdmgr", "update", &u.id, "-y", "--no-reboot-check"]) {
            did = true;
            waiting |= u.restart;
        } else {
            end = Err(ended::FAILED);
        }
        if h.ending() {
            break;
        }
    }
    if waiting {
        h.say("Needs you: restart the PC to finish the firmware update.");
    }
    if end.is_ok() && held && !did { Err(ended::HELD) } else { end }
}

pub fn firmware(h: &mut Helper, _: &[&str]) -> Step {
    install(h, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use serde_json::json;

    /// more: fields of the device, and of its newest version.
    fn device(name: &str, flags: &[&str], release: Value, more: Value) -> Value {
        let id: String = (name.bytes().map(|b| format!("{b:02x}")).collect::<String>() + &"0".repeat(40)).chars().take(40).collect();
        let mut device = json!({"Name": name, "DeviceId": id, "Plugin": "nvme", "Version": "1.0", "Flags": flags,
            "Releases": [{"Version": "2.0", "TrustFlags": ["trusted-payload", "trusted-metadata"], "Flags": []}, {"Version": "1.5", "Flags": ["is-downgrade"]}]});
        release.as_object().unwrap().iter().for_each(|(k, v)| device["Releases"][0][k] = v.clone());
        more.as_object().unwrap().iter().for_each(|(k, v)| device[k] = v.clone());
        device
    }

    fn plain(name: &str, flags: &[&str]) -> Value {
        device(name, flags, json!({}), json!({}))
    }

    fn read(devices: &[Value], sealed: bool) -> Vec<Update> {
        updates(&json!({"Devices": devices}).to_string(), sealed).unwrap()
    }

    #[test]
    fn plain_updates() {
        let found = read(
            &[device("SSD | 990", &["updatable", "needs-reboot"], json!({"Checksum": ["x"]}), json!({})), plain("Mouse", &["updatable"])],
            false,
        );
        let rows: Vec<_> = found.iter().map(|u| (&u.name[..], &u.old[..], &u.new[..], &u.why, u.restart)).collect();
        assert_eq!(rows, [("SSD / 990", "1.0", "2.0", &None, true), ("Mouse", "1.0", "2.0", &None, false)]);
    }

    #[test]
    fn a_person_is_needed() {
        for (words, one) in [
            ("recovery key", device("BIOS", &["updatable", "affects-fde"], json!({}), json!({"Plugin": "uefi_capsule"}))),
            ("on the device itself", plain("Dock", &["needs-bootloader"])),
            ("itself", device("Headset", &[], json!({"UpdateMessage": "Unplug it"}), json!({}))),
            ("not ready (system-power-too-low)", device("SSD", &[], json!({}), json!({"Problems": ["system-power-too-low"]}))),
            ("not ready", plain("SSD", &["locked"])),
            ("on purpose", plain("Hub", &["only-explicit-updates"])),
            ("signature", device("Hub", &[], json!({"TrustFlags": []}), json!({}))),
            ("normal update", device("Hub", &[], json!({"Flags": ["trusted-payload", "is-downgrade"]}), json!({}))),
        ] {
            let found = read(&[one], false);
            assert!(found[0].why.as_ref().unwrap().contains(words), "{words}");
        }
        let dbx = || device("UEFI dbx", &[], json!({}), json!({"Plugin": "uefi_dbx"}));
        assert!(read(&[dbx()], true)[0].why.as_ref().unwrap().contains("recovery key"));
        assert_eq!(read(&[dbx()], false)[0].why, None);
    }

    #[test]
    fn nothing_or_nonsense() {
        assert_eq!(read(&[], false), []);
        assert_eq!(read(&[json!({"Name": "x"}), json!({"DeviceId": "x", "Releases": []}), json!(5)], false), []);
        for bad in ["<html>no</html>", "", "{}", "[]", "{\"Devices\": 5}"] {
            assert_eq!(updates(bad, false), None);
        }
    }

    /// fwupd with these devices. "update" ends with this code.
    fn pc(devices: &[Value], code: i32, disks: &str) -> (Bench, Helper) {
        let b = Bench::new();
        let file = b.pc.put("/json", json!({"Devices": devices}).to_string());
        b.program("fwupdmgr", &format!("case \"$1\" in get-updates) /bin/cat {} ;; update) echo \"RAN $*\"; exit {code} ;; esac", file.display()));
        b.program("lsblk", disks);
        let h = b.helper();
        (b, h)
    }

    fn installs(alone: bool, devices: &[Value], code: i32, disks: &str) -> (Step, String) {
        let (b, mut h) = pc(devices, code, disks);
        assert_eq!(h.act("preview-firmware"), Ok(()));
        b.said();
        (install(&mut h, alone), b.said())
    }

    #[test]
    fn alone_installs_only_what_needs_nobody() {
        let (ssd, bios) = (plain("SSD", &["needs-reboot"]), plain("BIOS", &["affects-fde"]));
        let both = [ssd.clone(), bios.clone()];
        let (end, said) = installs(true, &both, 0, "");
        assert_eq!(said.matches("RAN").count(), 1);
        assert!(said.contains(&format!("RAN update {} -y --no-reboot-check\n", ssd["DeviceId"].as_str().unwrap())), "{said}");
        assert!(said.contains("Needs you: firmware for BIOS (1.0 to 2.0) was not installed") && said.contains("Needs you: restart the PC"));
        assert_eq!(end, Ok(()));
        assert_eq!(installs(true, &[bios], 0, "").0, Err(ended::HELD));
        assert_eq!(installs(false, &both, 0, "").1.matches("RAN").count(), 2);
        assert_eq!(installs(true, &[ssd], 1, "").0, Err(ended::FAILED));
    }

    #[test]
    fn a_disk_that_may_ask_for_its_recovery_key() {
        let dbx = [device("UEFI dbx", &[], json!({}), json!({"Plugin": "uefi_dbx"}))];
        assert!(installs(true, &dbx, 0, "").1.contains("RAN"));
        for disks in ["echo ext4; echo BitLocker", "exit 127"] {
            let (_, said) = installs(true, &dbx, 0, disks);
            assert!(!said.contains("RAN") && said.contains("recovery key"), "{said}");
        }
    }

    #[test]
    fn only_what_was_shown() {
        let (b, mut h) = pc(&[plain("SSD", &[])], 0, "");
        assert_eq!((h.act("firmware"), b.said()), (Err(CHANGED), "Refused: this list was not shown first.\n".into()));
        assert_eq!((h.act("preview-firmware"), b.said()), (Ok(()), "SSD: 1.0 to 2.0\n".into()));
        assert_eq!((h.act("firmware"), h.act("firmware")), (Ok(()), Err(CHANGED)));
        // fwupd has heard of a newer one since then
        assert_eq!(h.act("preview-firmware"), Ok(()));
        b.said();
        b.pc.put("/json", json!({"Devices": [device("SSD", &[], json!({"Version": "3.0"}), json!({}))]}).to_string());
        let (end, said) = (h.act("firmware"), b.said());
        assert!(end == Err(CHANGED) && said.starts_with("Stopped: the list changed") && !said.contains("RAN"), "{said}");
        let mut strange = plain("SSD", &[]);
        strange["DeviceId"] = json!("x; reboot");
        assert!(!installs(true, &[strange], 0, "").1.contains("RAN"));
    }

    #[test]
    fn without_an_answer() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("preview-firmware"), Err(ended::MISSING));
        b.program("fwupdmgr", "exit 2"); // nothing to do
        assert_eq!((h.act("preview-firmware"), h.shown.is_empty("firmware")), (Ok(()), true));
        for bad in ["exit 1", "echo '<html>'"] {
            b.program("fwupdmgr", bad);
            b.said();
            assert_eq!((h.act("preview-firmware"), b.said()), (Err(ended::FAILED), "The firmware service didn't answer.\n".into()));
        }
    }

    #[test]
    fn heavy_steps_wait_for_mains_power() {
        let flat = &[("type", "Battery"), ("status", "Discharging")][..];
        let full = &[("type", "Battery"), ("status", "Not charging")][..];
        let mouse = &[("type", "Battery"), ("status", "Discharging"), ("scope", "Device")][..];
        let (plug, unplugged) = (&[("type", "Mains"), ("online", "1")][..], &[("type", "Mains"), ("online", "0")][..]);
        let port = &[("type", "USB"), ("online", "1")][..]; // one that charges a phone says "online" on some laptops
        for (supplies, answer) in [
            (vec![], false),
            (vec![flat, unplugged], true),
            (vec![flat, plug], false),
            (vec![full, port], false),
            (vec![mouse], false),
            (vec![flat, unplugged, port], true),
        ] {
            let (b, mut h) = pc(&[plain("SSD", &[])], 0, "");
            for (n, supply) in supplies.iter().enumerate() {
                supply.iter().for_each(|(name, text)| drop(b.pc.put(&format!("/sys/class/power_supply/{n}/{name}"), format!("{text}\n"))));
            }
            assert_eq!(h.on_battery(), answer, "{supplies:?}");
            assert_eq!(h.act("preview-firmware"), Ok(()));
            assert_eq!(h.act("firmware"), if answer { Err(ended::HELD) } else { Ok(()) });
            assert_eq!(b.said().contains("RAN"), !answer);
        }
    }
}
