// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The devices that can wake the PC from sleep, and the rules with which this app keeps some of them from it or lets others do it.

use std::collections::BTreeMap;

use crate::pc::Pc;

/// The action of the admin helper: let-wake <usb or pci> <its name there> <maker:product> <on or off>
pub const LET: &str = "let-wake";

/// The action that turns on the services below.
pub const GRAPHICS: &str = "nvidia-sleep";

/// They save what is in the memory of an NVIDIA card before the PC sleeps, and bring it back.
pub const SAVERS: [&str; 3] = ["nvidia-suspend.service", "nvidia-hibernate.service", "nvidia-resume.service"];

/// In the same folder as the rules for controllers.
pub const RULES: &str = "70-tux-crew-wake.rules";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bus {
    Usb,
    Pci,
}

impl Bus {
    pub fn word(self) -> &'static str {
        match self {
            Bus::Usb => "usb",
            Bus::Pci => "pci",
        }
    }

    pub fn of(word: &str) -> Option<Bus> {
        [Bus::Usb, Bus::Pci].into_iter().find(|bus| bus.word() == word)
    }
}

/// How the rules know a device: by its maker and product, and one that is built in also by its place.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Known {
    pub bus: Bus,
    /// Empty for USB, where a device can be put in anywhere.
    pub place: String,
    pub maker: u16,
    pub product: u16,
}

impl Known {
    /// Its maker and product, such as 046d:c31c.
    pub fn model(&self) -> String {
        format!("{:04x}:{:04x}", self.maker, self.product)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Waker {
    /// What the kernel calls it on its bus, such as 1-4 or 0000:00:14.0.
    pub name: String,
    pub on: bool,
    pub known: Known,
}

impl Waker {
    /// Its folder in /sys.
    pub fn folder(&self) -> String {
        folder(self.known.bus, &self.name)
    }
}

fn folder(bus: Bus, name: &str) -> String {
    format!("/sys/bus/{}/devices/{name}", bus.word())
}

/// None: there is no such device, or it has no way to wake the PC.
pub fn one(pc: &Pc, bus: Bus, name: &str) -> Option<Waker> {
    if name.starts_with('.') || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b":.-".contains(&b)) {
        return None;
    }
    let folder = folder(bus, name);
    let on = match &pc.word(format!("{folder}/power/wakeup"))[..] {
        "enabled" => true,
        "disabled" => false,
        _ => return None,
    };
    let [maker, product] = if bus == Bus::Usb { ["idVendor", "idProduct"] } else { ["vendor", "device"] };
    let number = |file: &str| u16::from_str_radix(pc.word(format!("{folder}/{file}")).trim_start_matches("0x"), 16).ok();
    let place = if bus == Bus::Pci { name.to_string() } else { String::new() };
    Some(Waker { name: name.into(), on, known: Known { bus, place, maker: number(maker)?, product: number(product)? } })
}

pub fn all(pc: &Pc) -> Vec<Waker> {
    let of = |bus: Bus| {
        let mut names: Vec<String> = pc.list(folder(bus, "")).iter().filter_map(|path| Some(path.file_name()?.to_str()?.to_string())).collect();
        names.sort();
        names.into_iter().filter_map(move |name| one(pc, bus, &name)).collect::<Vec<_>>()
    };
    [Bus::Usb, Bus::Pci].into_iter().flat_map(of).collect()
}

/// What the user chose for a device: whether it may.
pub type Rules = BTreeMap<Known, bool>;

/// Takes back the rules for devices that aren't here now.
pub const FORGET: &str = "forget-wake";

pub fn parse(text: &str) -> Rules {
    let one = |line: &str| {
        let value = |key: &str| line.split(", ").find_map(|part| part.strip_prefix(key)?.strip_prefix("==\"")?.strip_suffix('"'));
        let number = |key: &str| u16::from_str_radix(value(key)?.trim_start_matches("0x"), 16).ok();
        let known = match Bus::of(value("SUBSYSTEM")?)? {
            Bus::Usb => Known { bus: Bus::Usb, place: String::new(), maker: number("ATTR{idVendor}")?, product: number("ATTR{idProduct}")? },
            Bus::Pci => Known { bus: Bus::Pci, place: value("KERNEL")?.into(), maker: number("ATTR{vendor}")?, product: number("ATTR{device}")? },
        };
        Some((known, line.ends_with("=\"enabled\"")))
    };
    text.lines().filter(|line| !line.starts_with('#')).filter_map(one).collect()
}

/// The file for these. A driver can change it when it takes the device, as that of keyboards does, so the rules hold then, too.
pub fn text(rules: &Rules) -> String {
    let mut lines = vec!["# Written by Tux Crew, on the page Power under Sleep. It can take this back there.".to_string()];
    for (Known { bus, place, maker, product }, may) in rules {
        let word = if *may { "enabled" } else { "disabled" };
        match bus {
            Bus::Usb => {
                lines.push(format!(
                    r#"ACTION=="add|bind", SUBSYSTEM=="usb", ENV{{DEVTYPE}}=="usb_device", ATTR{{idVendor}}=="{maker:04x}", ATTR{{idProduct}}=="{product:04x}", ATTR{{power/wakeup}}="{word}""#
                ));
                lines.push(format!(
                    r#"ACTION=="bind", SUBSYSTEM=="usb", ENV{{DEVTYPE}}=="usb_interface", ENV{{PRODUCT}}=="{maker:x}/{product:x}/*", ATTR{{../power/wakeup}}="{word}""#
                ));
            }
            Bus::Pci => lines.push(format!(
                r#"ACTION=="add|bind", SUBSYSTEM=="pci", KERNEL=="{place}", ATTR{{vendor}}=="0x{maker:04x}", ATTR{{device}}=="0x{product:04x}", ATTR{{power/wakeup}}="{word}""#
            )),
        }
    }
    lines.join("\n") + "\n"
}

/// The rules for devices that aren't here now.
pub fn gone(pc: &Pc) -> Vec<Known> {
    let here = all(pc);
    rules(pc).into_keys().filter(|known| !here.iter().any(|one| one.known == *known)).collect()
}

pub fn rules(pc: &Pc) -> Rules {
    parse(&pc.read(format!("{}/{RULES}", crate::pads::RULES_FOLDER)).unwrap_or_default())
}

#[doc(hidden)]
pub mod made_up {
    use crate::pc::Pc;

    /// A keyboard and a hub that never may, both on USB, the USB controller, and a card that can't.
    pub fn devices(pc: &Pc) {
        let usb = |name: &str, maker: &str, product: &str, title: &str, on: &str| {
            let folder = format!("/sys/bus/usb/devices/{name}");
            for (file, text) in [("idVendor", maker), ("idProduct", product), ("product", title), ("power/wakeup", on)] {
                pc.put(&format!("{folder}/{file}"), format!("{text}\n"));
            }
        };
        usb("1-3", "046d", "c31c", "Sample Keyboard", "enabled");
        usb("1-5", "1a40", "0101", "USB 2.0 Hub", "disabled");
        for (name, maker, product, on) in [("0000:00:14.0", "0x8086", "0xa36d", "enabled"), ("0000:01:00.0", "0x10de", "0x2705", "")] {
            let folder = format!("/sys/bus/pci/devices/{name}");
            for (file, text) in [("vendor", maker), ("device", product), ("class", "0x0c0330"), ("power/wakeup", on)] {
                pc.put(&format!("{folder}/{file}"), format!("{text}\n"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_wake_it() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        made_up::devices(&pc);
        let all = all(&pc);
        let short: Vec<_> = all.iter().map(|w| (w.name.as_str(), w.on, w.known.maker, w.known.place.as_str())).collect();
        assert_eq!(short, [("1-3", true, 0x046d, ""), ("1-5", false, 0x1a40, ""), ("0000:00:14.0", true, 0x8086, "0000:00:14.0")]);
        assert_eq!(all[0].folder(), "/sys/bus/usb/devices/1-3");
        for name in ["../1-3", ".", "", "1-3/power", "9-9"] {
            assert_eq!(one(&pc, Bus::Usb, name), None, "{name}");
        }
    }

    #[test]
    fn rules_are_read_as_they_were_written() {
        let usb = Known { bus: Bus::Usb, place: String::new(), maker: 0x046d, product: 0x0c1c };
        let pci = Known { bus: Bus::Pci, place: "0000:00:14.0".into(), maker: 0x8086, product: 0xa36d };
        let rules = Rules::from([(usb, true), (pci, false)]);
        let text = text(&rules);
        assert_eq!(parse(&text), rules);
        assert!(text.contains("ENV{PRODUCT}==\"46d/c1c/*\""), "{text}");
        assert!(parse("# x\nSUBSYSTEM==\"usb\"\n").is_empty());
    }
}
