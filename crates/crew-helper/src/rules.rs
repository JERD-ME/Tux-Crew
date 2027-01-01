// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The rules for udev that this app writes: who may use a game controller, and what may not wake the PC. Each kind has a file of its own, which goes
//! away with its last rule.

use crew_base::pads::{self, MAKER, RAW, RULES_FOLDER, VIRTUAL, Way};
use crew_base::wake::{self, Bus};
use crew_base::{ended, text::reason};

use crate::helper::{Helper, Step, WRONG};
use crate::own::Own;

/// None: the file goes away.
fn store(h: &mut Helper, name: &str, text: Option<String>) -> Step {
    let stored = Own::found(&h.pc, "/etc/udev").and_then(|udev| udev.found_folder("rules.d")).and_then(|folder| match &text {
        Some(text) => folder.put(name, 0o644, text),
        None if folder.has(name) => folder.remove(name),
        None => Ok(()),
    });
    if let Err(e) = stored {
        return h.end(ended::FAILED, format!("{RULES_FOLDER}/{name} couldn't be written: {}. Nothing has changed.", reason(&e)));
    }
    h.say(format!("{} {RULES_FOLDER}/{name}", if text.is_some() { "Written:" } else { "Not there any more:" }));
    h.step(&["udevadm", "control", "--reload"])
}

/// allow-controllers <raw or virtual> <on or off>, and for "raw on" the models that it is for, as maker:product
pub fn allow(h: &mut Helper, words: &[&str]) -> Step {
    let [what @ (RAW | VIRTUAL), on @ ("on" | "off"), ref models @ ..] = *words else { return h.unsupported() };
    if models.is_empty() == (what == RAW && on == "on") {
        return h.unsupported();
    }
    h.needs(&["udevadm"])?;
    let mut rules = pads::rules(&h.pc);
    let on = on == "on";
    if what == VIRTUAL {
        rules.makes = on;
    } else if on {
        let there =
            pads::all(&h.pc).into_iter().filter(|pad| pad.way != Way::Program && pads::is_so(&h.pc, pad) && !pads::raw(&h.pc, pad).is_empty());
        let agreed = |pad: &(u16, u16)| models.contains(&&format!("{:04x}:{:04x}", pad.0, pad.1)[..]);
        let there: Vec<(u16, u16)> = there.map(|pad| (pad.maker, pad.product)).filter(agreed).collect();
        if there.is_empty() {
            return h.end(WRONG, "Refused: no controller is connected that this would be for.");
        }
        rules.raw.extend(there);
    } else {
        rules.raw.clear();
    }
    store(h, pads::RULES, (!rules.is_empty()).then(|| rules.text()))?;
    if !on {
        h.say("What was open already stays open until the next start of the PC.");
        return Ok(());
    }
    if what == VIRTUAL {
        if !h.pc.exists(MAKER) || !h.pc.exists("/sys/class/misc/uinput") {
            h.step(&["modprobe", "uinput"])?;
        }
        h.step(&["udevadm", "trigger", "--action=change", "--sysname-match=uinput"])?;
    } else {
        h.step(&["udevadm", "trigger", "--action=change", "--subsystem-match=hidraw"])?;
    }
    h.step(&["udevadm", "settle", "--timeout=20"])
}

/// let-wake <usb or pci> <its name there> <maker:product> <on or off>
pub fn wake(h: &mut Helper, words: &[&str]) -> Step {
    let [bus, name, model, on @ ("on" | "off")] = *words else { return h.unsupported() };
    let Some(bus) = Bus::of(bus) else { return h.unsupported() };
    h.needs(&["udevadm"])?;
    let Some(waker) = wake::one(&h.pc, bus, name) else {
        return h.end(WRONG, "Refused: there is no such device any more, or it has no way to wake the PC.");
    };
    if waker.known.model() != model {
        return h.end(WRONG, "Refused: another device is connected there now. Look at the list again.");
    }
    let on = on == "on";
    let mut rules = wake::rules(&h.pc);
    let before = rules.clone();
    match rules.remove(&waker.known) {
        Some(other) if other != on => (), // it is as it was without this app
        _ => drop(rules.insert(waker.known.clone(), on)),
    }
    if rules != before {
        store(h, wake::RULES, (!rules.is_empty()).then(|| wake::text(&rules)))?;
    }
    // of the same maker and product there can be more than one
    for one in wake::all(&h.pc).into_iter().filter(|one| one.known == waker.known && one.on != on) {
        let file = format!("{}/power/wakeup", one.folder());
        let word = if on { "enabled" } else { "disabled" };
        if let Err(e) = std::fs::write(h.pc.path(&file), word) {
            return h.end(ended::FAILED, format!("{file} couldn't be changed: {}", reason(&e)));
        }
        h.say(format!("{file} = {word}"));
    }
    h.say(match on {
        true => "It may wake the PC, also after the next start.",
        false => "It doesn't wake the PC any more, also after the next start.",
    });
    Ok(())
}

/// What was set for devices that aren't here now.
pub fn forget_wake(h: &mut Helper, _: &[&str]) -> Step {
    h.needs(&["udevadm"])?;
    let gone = wake::gone(&h.pc);
    if gone.is_empty() {
        h.say("There is no rule for a device that isn't here.");
        return Ok(());
    }
    let mut rules = wake::rules(&h.pc);
    rules.retain(|known, _| !gone.contains(known));
    store(h, wake::RULES, (!rules.is_empty()).then(|| wake::text(&rules)))?;
    gone.iter().for_each(|known| h.say(format!("Taken back for {}", known.model())));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const PADS: &str = "/etc/udev/rules.d/70-tux-crew-controllers.rules";
    const WAKE: &str = "/etc/udev/rules.d/70-tux-crew-wake.rules";

    #[test]
    fn who_may_use_controllers() {
        let b = Bench::new();
        b.tells(&["udevadm", "modprobe"]);
        b.pc.put("/etc/os-release", "");
        let mut h = b.helper();
        assert_eq!(h.act("allow-controllers raw on 054c:0ce6"), Err(WRONG));
        b.pc.put("/proc/bus/input/devices", pads::made_up::DEVICES);
        assert_eq!(h.act("allow-controllers raw on 054c:0ce6"), Err(WRONG)); // none of them speaks HID
        const DUAL: &str = "/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0004";
        b.pc.put(&format!("{DUAL}/hidraw/hidraw7/dev"), "1:7");
        assert_eq!(h.act("allow-controllers raw on 054c:0ce6"), Err(WRONG)); // the list says so, but nothing in /sys does
        pads::made_up::event(&b.pc, "event14", DUAL, ["28de", "11ff"]);
        assert_eq!(h.act("allow-controllers raw on 054c:0ce6"), Err(WRONG)); // the name of a device could have made this up
        pads::made_up::event(&b.pc, "event14", DUAL, ["054c", "0ce6"]);
        assert_eq!(h.act("allow-controllers raw on 045e:028e"), Err(WRONG)); // the question was about another one
        b.said();
        assert_eq!(h.act("allow-controllers raw on 054c:0ce6"), Ok(()));
        let said = b.said();
        for line in ["RAN udevadm control --reload", "RAN udevadm trigger --action=change --subsystem-match=hidraw", "RAN udevadm settle"] {
            assert!(said.contains(line), "{said}");
        }
        let text = b.pc.read(PADS).unwrap();
        assert!(text.contains("*:054C:0CE6.*") && !text.contains("uinput") && !text.contains("28DE"), "{text}");
        assert_eq!(h.act("allow-controllers virtual on"), Ok(()));
        assert!(b.said().contains("RAN modprobe uinput"));
        assert!(b.pc.read(PADS).unwrap().contains("uinput"));
        assert_eq!(h.act("allow-controllers raw off"), Ok(()));
        let text = b.pc.read(PADS).unwrap();
        assert!(!text.contains("054C") && text.contains("uinput"), "{text}");
        assert_eq!(h.act("allow-controllers virtual off"), Ok(()));
        assert!(!b.pc.exists(PADS));
        for bad in [
            "allow-controllers",
            "allow-controllers x on",
            "allow-controllers raw yes",
            "allow-controllers raw on",
            "allow-controllers raw off 054c:0ce6",
        ] {
            assert!(h.act(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_may_wake_the_pc() {
        let b = Bench::new();
        b.tells(&["udevadm"]);
        wake::made_up::devices(&b.pc);
        b.pc.put("/etc/os-release", "");
        let mut h = b.helper();
        let now = |name: &str| b.pc.word(format!("/sys/bus/{name}/power/wakeup"));
        assert_eq!((h.act("let-wake usb 1-3 046d:c077 off"), b.pc.exists(WAKE)), (Err(WRONG), false)); // the mouse that was there before
        assert_eq!(h.act("let-wake usb 1-3 046d:c31c off"), Ok(()));
        assert_eq!((now("usb/devices/1-3"), now("pci/devices/0000:00:14.0")), ("disabled".into(), "enabled".into()));
        assert!(b.pc.read(WAKE).unwrap().contains(r#"ATTR{idVendor}=="046d""#));
        assert!(b.said().contains("RAN udevadm control --reload"));
        assert_eq!(h.act("let-wake pci 0000:00:14.0 8086:a36d off"), Ok(()));
        assert_eq!(wake::rules(&b.pc).len(), 2);
        assert_eq!((h.act("let-wake usb 1-3 046d:c31c on"), h.act("let-wake pci 0000:00:14.0 8086:a36d on")), (Ok(()), Ok(())));
        assert_eq!((now("usb/devices/1-3"), b.pc.exists(WAKE)), ("enabled".into(), false));
        // one that isn't plugged in any more
        assert_eq!((h.act("let-wake usb 1-3 046d:c31c off"), h.act("let-wake pci 0000:00:14.0 8086:a36d off")), (Ok(()), Ok(())));
        assert_eq!((h.act("forget-wake"), wake::rules(&b.pc).len()), (Ok(()), 2));
        std::fs::remove_dir_all(b.pc.path("/sys/bus/usb/devices/1-3")).unwrap();
        assert_eq!((h.act("forget-wake"), wake::rules(&b.pc).len()), (Ok(()), 1));
        assert!(b.said().ends_with("Taken back for 046d:c31c\n"));
        assert_eq!(h.act("let-wake pci 0000:00:14.0 8086:a36d on"), Ok(()));
        assert!(!b.pc.exists(WAKE));
        wake::made_up::devices(&b.pc);
        // the hub never may by itself
        assert_eq!((h.act("let-wake usb 1-5 1a40:0101 on"), now("usb/devices/1-5")), (Ok(()), "enabled".into()));
        assert_eq!((h.act("let-wake usb 1-5 1a40:0101 on"), wake::rules(&b.pc).len()), (Ok(()), 1));
        assert_eq!((h.act("let-wake usb 1-5 1a40:0101 off"), now("usb/devices/1-5"), b.pc.exists(WAKE)), (Ok(()), "disabled".into(), false));
        for bad in [
            "let-wake usb 9-9 046d:c31c off",
            "let-wake pci 0000:01:00.0 10de:2705 off",
            "let-wake usb ../x 046d:c31c off",
            "let-wake x 1-3 046d:c31c off",
            "let-wake usb 1-3 046d:c31c x",
        ] {
            assert!(h.act(bad).is_err(), "{bad}");
        }
        assert!(!b.pc.exists(WAKE));
    }
}
