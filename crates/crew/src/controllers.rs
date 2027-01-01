// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Game controllers: which there are, how full their batteries are, what the user may do with them, and which ones Linux has no driver for.

use std::path::Path;

#[doc(hidden)]
pub use crew_base::pads::made_up;
use crew_base::pads::{self, ALLOW, MAKER, RAW, Rules, VIRTUAL};
pub use crew_base::pads::{Pad, RULES, RULES_FOLDER, Way};
use nix::unistd::{AccessFlags, access};

use crate::pc::Pc;
use crate::step::Fix;
use crate::system::Pm;
use crate::text::printable;
use crate::tr;

pub mod live;

pub const SONY: u16 = 0x054c;
pub const NINTENDO: u16 = 0x057e;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Battery {
    /// In percent. Some controllers only know a word such as "Low".
    pub charge: Option<u8>,
    pub level: String,
    pub charging: bool,
}

impl Battery {
    pub fn is_low(&self) -> bool {
        !self.charging && self.charge.map_or(["Low", "Critical"].contains(&&self.level[..]), |charge| charge <= 15)
    }

    pub fn words(&self) -> String {
        let level = match (self.charge, &self.level[..]) {
            (Some(charge), _) => format!("{charge} %"),
            (None, "Critical") => tr!("almost empty"),
            (None, "Low") => tr!("low"),
            (None, "Normal") => tr!("half full"),
            (None, "High") => tr!("well charged"),
            (None, "Full") => tr!("full"),
            _ => String::new(),
        };
        match (level.is_empty(), self.charging) {
            (false, true) => tr!("{level}, charging", level),
            (true, true) => tr!("charging"),
            _ => level,
        }
    }
}

/// A controller, and what the user can do with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Controller {
    pub pad: Pad,
    pub battery: Option<Battery>,
    /// Its buttons can be read.
    pub usable: bool,
    /// It has a raw device, and whether the user may use all of these.
    pub raw: Option<bool>,
}

/// What is connected, but doesn't work as a controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// A controller that works with the driver xpad, which this kernel doesn't have or hasn't given it.
    NoXpad,
    /// The wireless adapter for Xbox controllers, which Linux takes for a Wi-Fi card or for nothing at all.
    XboxAdapter,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Idle {
    pub name: String,
    pub place: String,
    pub trouble: Trouble,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct All {
    pub controllers: Vec<Controller>,
    pub idle: Vec<Idle>,
    /// The user may make a virtual controller, as Steam Input does. None: this kernel can't.
    pub makes: Option<bool>,
    /// What this app has allowed.
    pub rules: Rules,
}

type Can<'a> = &'a dyn Fn(&Path, AccessFlags) -> bool;

fn battery(pc: &Pc, pad: &Pad) -> Option<Battery> {
    // at the controller itself, or beside its buttons
    let above = Path::new(&pad.device).parent()?.display().to_string();
    let found = [&pad.device, &above].into_iter().flat_map(|place| pc.list(format!("{place}/power_supply"))).next()?;
    let word = |file: &str| pc.word(pc.shown(&found).join(file));
    let battery = Battery {
        charge: word("capacity").parse().ok().filter(|n| *n <= 100),
        level: Some(word("capacity_level")).filter(|level| level != "Unknown").unwrap_or_default(),
        charging: ["Charging", "Full"].contains(&&word("status")[..]),
    };
    (battery.charge.is_some() || !battery.level.is_empty()).then_some(battery)
}

/// The parts of USB devices that are controllers in the way of an Xbox, and that nothing has taken.
fn idle(pc: &Pc) -> Vec<Idle> {
    let mut found: Vec<Idle> = vec![];
    for path in pc.list("/sys/bus/usb/devices") {
        let place = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some((device, _)) = place.split_once(':') else { continue };
        let word = |file: &str| pc.word(format!("/sys/bus/usb/devices/{place}/{file}"));
        let of_device = |file: &str| pc.word(format!("/sys/bus/usb/devices/{device}/{file}"));
        let driver = std::fs::read_link(path.join("driver")).ok().and_then(|to| Some(to.file_name()?.to_string_lossy().into_owned()));
        let kind = [word("bInterfaceClass"), word("bInterfaceSubClass"), word("bInterfaceProtocol")];
        let trouble = match (&of_device("idVendor")[..], &of_device("idProduct")[..], kind.each_ref().map(String::as_str)) {
            ("045e", "02e6" | "02fe", _) if !driver.as_ref().is_some_and(|name| name.starts_with("xone") || name.starts_with("xow")) => {
                Trouble::XboxAdapter
            }
            (_, _, ["ff", "5d", "01" | "81"] | ["ff", "47", "d0"]) if driver.is_none() => Trouble::NoXpad,
            _ => continue,
        };
        // the controllers of the Xbox One have more parts of that kind, for sound, which no driver takes
        let taken = pc.list(format!("/sys/bus/usb/devices/{device}")).iter().any(|part| {
            part.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&format!("{device}:"))) && part.join("driver").exists()
        });
        if found.iter().any(|one| one.place == device) || (trouble == Trouble::NoXpad && taken) {
            continue;
        }
        let name = [of_device("manufacturer"), of_device("product")].join(" ").trim().to_string();
        found.push(Idle { name, place: device.into(), trouble });
    }
    found
}

fn read_with(pc: &Pc, can: Can) -> All {
    let both = AccessFlags::R_OK | AccessFlags::W_OK;
    let one = |pad: Pad| {
        let raw = pads::raw(pc, &pad);
        let open = |name: &String| can(&pc.path(format!("/dev/{name}")), both);
        Controller {
            battery: battery(pc, &pad),
            usable: can(&pc.path(format!("/dev/input/{}", pad.event)), AccessFlags::R_OK),
            raw: (!raw.is_empty()).then(|| raw.iter().all(open)),
            pad,
        }
    };
    All {
        controllers: pads::all(pc).into_iter().map(one).collect(),
        idle: idle(pc),
        makes: pc.exists(MAKER).then(|| can(&pc.path(MAKER), both)),
        rules: pads::rules(pc),
    }
}

/// Is there anything to show, even where no games are? What was allowed here can also be taken back without a controller.
pub fn any(pc: &Pc) -> bool {
    pads::all(pc).iter().any(|pad| pad.way != Way::Program) || !idle(pc).is_empty() || !pads::rules(pc).is_empty()
}

pub fn read(pc: &Pc) -> All {
    read_with(pc, &|path, how| access(path, how).is_ok())
}

/// The package with rules for nearly all controllers, where the distribution has one. Elsewhere they come with Steam itself.
pub fn package(pm: Pm) -> Option<&'static str> {
    [Pm::Dnf, Pm::Apt, Pm::Zypper].contains(&pm).then_some("steam-devices")
}

fn step(what: &str, on: bool, title: String, note: String) -> Fix {
    Fix { record: "tool".into(), ..Fix::admin(format!("{ALLOW} {what} {}", if on { "on" } else { "off" }), title, note) }
}

/// Lets the person at the PC use all that these controllers can do.
pub fn allow_raw(pads: &[Pad]) -> Fix {
    let (mut models, mut names) = (vec![], vec![]);
    for pad in pads {
        let model = format!("{:04x}:{:04x}", pad.maker, pad.product);
        if !models.contains(&model) {
            names.push(format!("{} ({model})", printable(&pad.name, 100)));
            models.push(model);
        }
    }
    let note = tr!(
        "Whoever sits at this PC may then use everything that these controllers can do, such as their light, motion sensors and touchpad: {names}. This is a rule in {file}, for these models only. Take it back here at any time.",
        names = names.join(", "),
        file = format!("{}/{}", RULES_FOLDER, RULES)
    );
    let fix = step(RAW, true, tr!("Allow full access to the connected controllers"), note);
    Fix { id: format!("{} {}", fix.id, models.join(" ")), ..fix }
}

pub fn stop_raw() -> Fix {
    let note = tr!("Buttons and sticks work without it, too. Games and Steam can't use the rest of these controllers any more after the next start.");
    step(RAW, false, tr!("Take the full access to controllers back"), note)
}

/// Lets the person at the PC make virtual controllers.
pub fn allow_virtual(on: bool) -> Fix {
    if !on {
        let note = tr!("Steam Input can't turn one controller into another any more after the next start. Games still see the real one.");
        return step(VIRTUAL, false, tr!("Take the right to make virtual controllers back"), note);
    }
    let note = tr!(
        "Steam Input needs this: it reads the real controller and shows games one that they know. But the same right lets every program that you start press keys and move the mouse as if you did it, in any window. Only allow it if you need Steam Input. This is a rule in {file}. Take it back here at any time.",
        file = format!("{}/{}", RULES_FOLDER, RULES)
    );
    Fix { grave: true, ..step(VIRTUAL, true, tr!("Allow virtual controllers"), note) }
}

/// What stands on the button. The kernel gives the same number to X of an Xbox and to the triangle.
pub fn button_name(maker: u16, code: u16) -> String {
    let of = |xbox: &str, sony: &str, nintendo: &str| match maker {
        SONY => sony.to_string(),
        NINTENDO => nintendo.to_string(),
        _ => xbox.to_string(),
    };
    match code {
        0x130 => match maker {
            SONY => tr!("Cross"),
            _ => of("A", "", "B"),
        },
        0x131 => match maker {
            SONY => tr!("Circle"),
            _ => of("B", "", "A"),
        },
        0x133 => match maker {
            SONY => tr!("Triangle"),
            _ => "X".into(),
        },
        0x134 => match maker {
            SONY => tr!("Square"),
            _ => "Y".into(),
        },
        0x136 => of("LB", "L1", "L"),
        0x137 => of("RB", "R1", "R"),
        0x138 => of("LT", "L2", "ZL"),
        0x139 => of("RT", "R2", "ZR"),
        0x13a => of("View", "Create", "−"),
        0x13b => of("Menu", "Options", "+"),
        0x13c => of("Xbox", "PS", "Home"),
        0x13d => tr!("Left stick"),
        0x13e => tr!("Right stick"),
        0x220 => tr!("Up"),
        0x221 => tr!("Down"),
        0x222 => tr!("Left"),
        0x223 => tr!("Right"),
        0x120..=0x12f => tr!("Button {n}", n = code - 0x120 + 1),
        0x132 | 0x135 | 0x13f => tr!("Button {n}", n = code - 0x130 + 1),
        0x2c0..=0x2e7 => tr!("Extra button {n}", n = code - 0x2c0 + 1),
        _ => tr!("Button {n}", n = code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUAL: &str = "/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0004";

    fn pc() -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/proc/bus/input/devices", pads::made_up::DEVICES);
        pc.put(&format!("{DUAL}/hidraw/hidraw7/dev"), "1:7");
        for (file, text) in [("capacity", "10"), ("status", "Discharging"), ("scope", "Device")] {
            pc.put(&format!("{DUAL}/power_supply/ps-controller-battery-x/{file}"), text);
        }
        pc.put("/dev/uinput", "");
        (folder, pc)
    }

    #[test]
    fn what_the_user_can_do() {
        let (_folder, pc) = pc();
        let all = read_with(&pc, &|path, _| path.ends_with("event12") || path.ends_with("event14"));
        let short: Vec<_> = all.controllers.iter().map(|one| (one.pad.event.as_str(), one.usable, one.raw)).collect();
        assert_eq!(short, [("event12", true, None), ("event14", true, Some(false)), ("event16", false, None)]);
        assert_eq!(all.makes, Some(false));
        let battery = all.controllers[1].battery.clone().unwrap();
        assert_eq!((battery.is_low(), battery.words()), (true, "10 %".to_string()));
        assert_eq!(all.controllers[0].battery, None);
        pc.put(&format!("{DUAL}/power_supply/ps-controller-battery-x/status"), "Charging");
        let all = read_with(&pc, &|_, _| true);
        assert_eq!((all.controllers[1].raw, all.makes), (Some(true), Some(true)));
        assert_eq!(all.controllers[1].battery.as_ref().map(|b| (b.is_low(), b.words())), Some((false, "10 %, charging".to_string())));
    }

    #[test]
    fn what_was_allowed_stays_in_sight() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        assert!(!any(&pc));
        pc.put("/etc/udev/rules.d/70-tux-crew-controllers.rules", Rules { makes: true, ..Rules::default() }.text());
        assert!(any(&pc));
    }

    #[test]
    fn a_battery_that_only_knows_words() {
        for (level, words, low) in [("Low", "low", true), ("Normal", "half full", false), ("Full", "full", false)] {
            let battery = Battery { level: level.into(), ..Battery::default() };
            assert_eq!((battery.words(), battery.is_low()), (words.to_string(), low));
        }
    }

    #[test]
    fn those_without_a_driver() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let device = |name: &str, maker: &str, product: &str, title: &str| {
            for (file, text) in [("idVendor", maker), ("idProduct", product), ("product", title)] {
                pc.put(&format!("/sys/bus/usb/devices/{name}/{file}"), text);
            }
        };
        let part = |name: &str, kind: [&str; 3], driver: &str| {
            for (file, text) in ["bInterfaceClass", "bInterfaceSubClass", "bInterfaceProtocol"].into_iter().zip(kind) {
                pc.put(&format!("/sys/bus/usb/devices/{name}/{file}"), text);
            }
            if !driver.is_empty() {
                std::os::unix::fs::symlink(format!("/sys/bus/usb/drivers/{driver}"), pc.path(format!("/sys/bus/usb/devices/{name}/driver"))).unwrap();
            }
        };
        device("1-1", "045e", "028e", "Controller");
        part("1-1:1.0", ["ff", "5d", "01"], "");
        part("1-1:1.1", ["ff", "5d", "03"], "");
        device("1-2", "045e", "02ea", "Controller");
        part("1-2:1.0", ["ff", "47", "d0"], "xpad");
        device("1-3", "045e", "02e6", "XBOX ACC");
        part("1-3:1.0", ["ff", "ff", "ff"], "mt76x2u");
        device("1-4", "046d", "c31c", "Keyboard");
        part("1-4:1.0", ["03", "01", "01"], "");
        let found = idle(&pc);
        let short: Vec<_> = found.iter().map(|one| (one.place.as_str(), one.name.as_str(), one.trouble)).collect();
        assert_eq!(short, [("1-1", "Controller", Trouble::NoXpad), ("1-3", "XBOX ACC", Trouble::XboxAdapter)]);
    }

    #[test]
    fn names_of_buttons() {
        let names = |maker| [0x130, 0x133, 0x134, 0x13a].map(|code| button_name(maker, code)).join(" ");
        assert_eq!(names(0x045e), "A X Y View");
        assert_eq!(names(SONY), "Cross Triangle Square Create");
        assert_eq!(names(NINTENDO), "B X Y −");
        assert_eq!((button_name(1, 0x120), button_name(1, 0x2c1)), ("Button 1".into(), "Extra button 2".into()));
    }
}
