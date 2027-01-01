// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The game controllers that Linux knows, and the rules with which this app lets the person at the PC use them.

use std::collections::BTreeSet;

use crate::pc::Pc;

/// The action of the admin helper: allow-controllers <raw or virtual> <on or off>
pub const ALLOW: &str = "allow-controllers";
/// Everything that a controller can do, such as its light and its motion sensors, and not only its buttons.
pub const RAW: &str = "raw";
/// Making a controller that isn't there, which Steam Input does.
pub const VIRTUAL: &str = "virtual";

pub const RULES: &str = "70-tux-crew-controllers.rules";
pub const RULES_FOLDER: &str = "/etc/udev/rules.d";

/// The device that programs make others with.
pub const MAKER: &str = "/dev/uinput";

/// A row of bits as the kernel writes it down: hexadecimal words of 64 bits, the highest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bits(Vec<u64>);

impl Bits {
    fn read(text: &str) -> Bits {
        Bits(text.split_whitespace().rev().map(|word| u64::from_str_radix(word, 16).unwrap_or_default()).collect())
    }

    pub fn has(&self, n: u16) -> bool {
        self.0.get(usize::from(n) / 64).is_some_and(|word| word >> (n % 64) & 1 == 1)
    }

    pub fn all(&self) -> impl Iterator<Item = u16> + '_ {
        (0..self.0.len() as u16 * 64).filter(|n| self.has(*n))
    }
}

/// How it is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Usb,
    Bluetooth,
    /// A program has made it.
    Program,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pad {
    pub name: String,
    pub way: Way,
    pub maker: u16,
    pub product: u16,
    /// Its device in /dev/input, such as event12.
    pub event: String,
    pub keys: Bits,
    pub axes: Bits,
    pub rumbles: bool,
    /// The folder in /sys of the thing that the kernel has made this from.
    pub device: String,
}

/// Has it the buttons and sticks of a controller? A keyboard or mouse can say that it had them all.
fn is_pad(keys: &Bits, axes: &Bits, about: &Bits) -> bool {
    const LETTERS: [u16; 3] = [30, 44, 50]; // A, Z and M
    const ACCELEROMETER: u16 = 6;
    let buttons = (0x120..0x13f).any(|n| keys.has(n));
    let turns = axes.has(0) || axes.has(0x10) || (0x220..0x224).any(|n| keys.has(n));
    buttons && turns && !about.has(ACCELEROMETER) && !LETTERS.iter().all(|n| keys.has(*n))
}

/// What /proc/bus/input/devices says.
pub fn parse(said: &str) -> Vec<Pad> {
    let one = |block: &str| {
        let line = |start: &str| block.lines().find_map(|line| line.strip_prefix(start)).unwrap_or_default().trim();
        let word = |start: &str| line("I: ").split(' ').find_map(|word| u16::from_str_radix(word.strip_prefix(start)?, 16).ok()).unwrap_or_default();
        let (keys, axes) = (Bits::read(line("B: KEY=")), Bits::read(line("B: ABS=")));
        if !is_pad(&keys, &axes, &Bits::read(line("B: PROP="))) {
            return None;
        }
        let event = line("H: Handlers=").split(' ').find(|word| word.starts_with("event"))?.to_string();
        let folder = line("S: Sysfs=");
        let way = match word("Bus=") {
            _ if folder.starts_with("/devices/virtual/input/") => Way::Program,
            3 => Way::Usb,
            5 => Way::Bluetooth,
            _ => Way::Other,
        };
        let device = folder.split_once("/input/input").map_or(folder, |(device, _)| device);
        Some(Pad {
            name: line("N: Name=").trim_matches('"').trim().to_string(),
            way,
            maker: word("Vendor="),
            product: word("Product="),
            event,
            keys,
            axes,
            rumbles: Bits::read(line("B: FF=")).has(0x50),
            device: format!("/sys{device}"),
        })
    };
    said.split("\n\n").filter_map(one).collect()
}

pub fn all(pc: &Pc) -> Vec<Pad> {
    parse(&pc.read("/proc/bus/input/devices").unwrap_or_default())
}

/// Does /sys say the same about it as the list? The name of a device can hold anything, also what looks like more lines of the list.
pub fn is_so(pc: &Pc, pad: &Pad) -> bool {
    let folder = format!("/sys/class/input/{}/device", pad.event);
    let number = |file: &str| u16::from_str_radix(&pc.word(format!("{folder}/id/{file}")), 16).ok();
    let real = |path: String| std::fs::canonicalize(pc.path(path)).ok();
    let made_from = real(format!("{folder}/device"));
    number("vendor") == Some(pad.maker) && number("product") == Some(pad.product) && made_from.is_some() && made_from == real(pad.device.clone())
}

/// The devices for everything that it can do, such as hidraw3. Only controllers that speak HID have one.
pub fn raw(pc: &Pc, pad: &Pad) -> Vec<String> {
    let mut found: Vec<String> =
        pc.list(format!("{}/hidraw", pad.device)).iter().filter_map(|path| Some(path.file_name()?.to_str()?.to_string())).collect();
    found.retain(|name| name.strip_prefix("hidraw").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())));
    found.sort();
    found
}

/// What the file with the rules lets the person at the PC do.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rules {
    /// Makers and products whose raw devices may be used.
    pub raw: BTreeSet<(u16, u16)>,
    pub makes: bool,
}

impl Rules {
    pub fn read(text: &str) -> Rules {
        let mut rules = Rules::default();
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            if line.starts_with("KERNEL==\"uinput\"") {
                rules.makes = true;
            } else if let Some((_, rest)) = line.split_once("KERNELS==\"*:") {
                let mut words = rest.split(['.', ':']);
                let mut number = || words.next().and_then(|word| u16::from_str_radix(word, 16).ok());
                if let (Some(maker), Some(product)) = (number(), number()) {
                    rules.raw.insert((maker, product));
                }
            }
        }
        rules
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty() && !self.makes
    }

    /// "uaccess" gives a device to whoever sits at the PC, for as long as they do.
    pub fn text(&self) -> String {
        let mut lines = vec!["# Written by Tux Crew, on the page Gaming under Controllers. It can take this back there.".to_string()];
        lines.extend(self.raw.iter().map(|(maker, product)| {
            format!(r#"KERNEL=="hidraw*", SUBSYSTEM=="hidraw", KERNELS=="*:{maker:04X}:{product:04X}.*", MODE="0660", TAG+="uaccess""#)
        }));
        if self.makes {
            lines.push(r#"KERNEL=="uinput", SUBSYSTEM=="misc", MODE="0660", TAG+="uaccess", OPTIONS+="static_node=uinput""#.into());
        }
        lines.join("\n") + "\n"
    }
}

pub fn rules(pc: &Pc) -> Rules {
    Rules::read(&pc.read(format!("{RULES_FOLDER}/{RULES}")).unwrap_or_default())
}

#[doc(hidden)]
pub mod made_up {
    use crate::pc::Pc;

    /// What /sys says about a device in /dev/input: which thing it was made from, and its maker and product.
    pub fn event(pc: &Pc, name: &str, device: &str, model: [&str; 2]) {
        let folder = format!("/sys/class/input/{name}/device");
        pc.put(&format!("{folder}/id/vendor"), model[0]);
        pc.put(&format!("{folder}/id/product"), model[1]);
        let link = pc.path(format!("{folder}/device"));
        if !link.is_symlink() {
            std::os::unix::fs::symlink(pc.path(device), link).expect("a link in the test's own folder");
        }
    }

    /// An Xbox controller by cable, one of a PlayStation by Bluetooth with its motion sensors and touchpad, a virtual one, a keyboard, and a receiver
    /// that says it could be anything.
    pub const DEVICES: &str = r#"I: Bus=0003 Vendor=046d Product=c31c Version=0110
N: Name="Sample Keyboard"
P: Phys=usb-0000:00:14.0-3/input0
S: Sysfs=/devices/pci0000:00/0000:00:14.0/usb1/1-3/1-3:1.0/0003:046D:C31C.0001/input/input5
U: Uniq=
H: Handlers=sysrq kbd event4 leds 
B: PROP=0
B: EV=120013
B: KEY=1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe
B: MSC=10
B: LED=7

I: Bus=0003 Vendor=045e Product=02ea Version=0301
N: Name="Microsoft Xbox One S pad"
P: Phys=usb-0000:00:14.0-2/input0
S: Sysfs=/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/input/input20
U: Uniq=
H: Handlers=event12 js0 
B: PROP=0
B: EV=20000b
B: KEY=7cdb000000000000 0 0 0 0
B: ABS=3003f
B: FF=107030000 0

I: Bus=0005 Vendor=054c Product=0ce6 Version=8100
N: Name="DualSense Wireless Controller"
P: Phys=00:00:5e:00:53:01
S: Sysfs=/devices/virtual/misc/uhid/0005:054C:0CE6.0004/input/input30
U: Uniq=00:00:5e:00:53:02
H: Handlers=event14 js1 
B: PROP=0
B: EV=20000b
B: KEY=7fdb000000000000 0 0 0 0
B: ABS=3003f
B: FF=107030000 0

I: Bus=0005 Vendor=054c Product=0ce6 Version=8100
N: Name="DualSense Wireless Controller Motion Sensors"
P: Phys=00:00:5e:00:53:01
S: Sysfs=/devices/virtual/misc/uhid/0005:054C:0CE6.0004/input/input31
U: Uniq=00:00:5e:00:53:02
H: Handlers=event15 
B: PROP=40
B: EV=19
B: ABS=3f
B: MSC=20

I: Bus=0003 Vendor=28de Product=11ff Version=0001
N: Name="Microsoft X-Box 360 pad 0"
P: Phys=
S: Sysfs=/devices/virtual/input/input40
U: Uniq=
H: Handlers=event16 js2 
B: PROP=0
B: EV=20000b
B: KEY=7cdb000000000000 0 0 0 0
B: ABS=3003f
B: FF=107030000 0

I: Bus=0003 Vendor=1234 Product=0001 Version=0110
N: Name="Sample Receiver"
P: Phys=usb-0000:00:14.0-5/input2
S: Sysfs=/devices/pci0000:00/0000:00:14.0/usb1/1-5/1-5:1.2/0003:1234:0001.0009/input/input9
U: Uniq=
H: Handlers=sysrq kbd event9 js3 
B: PROP=0
B: EV=1f
B: KEY=ffffffffffffffff ffffffffffffffff ffffffffffffffff ffffffffffffffff ffffffffffffffff fffffffffffffffe
B: REL=1fff
B: ABS=ffffff01ffffffff
B: MSC=10

"#;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_controllers() {
        let all = parse(made_up::DEVICES);
        let short: Vec<_> = all.iter().map(|pad| (pad.name.as_str(), pad.way, pad.event.as_str(), pad.rumbles)).collect();
        assert_eq!(
            short,
            [
                ("Microsoft Xbox One S pad", Way::Usb, "event12", true),
                ("DualSense Wireless Controller", Way::Bluetooth, "event14", true),
                ("Microsoft X-Box 360 pad 0", Way::Program, "event16", true)
            ]
        );
        assert_eq!(all[1].device, "/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0004");
        assert_eq!((all[0].maker, all[0].product), (0x045e, 0x02ea));
        assert_eq!(all[0].keys.all().collect::<Vec<_>>(), [0x130, 0x131, 0x133, 0x134, 0x136, 0x137, 0x13a, 0x13b, 0x13c, 0x13d, 0x13e]);
        assert_eq!(all[0].axes.all().collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 0x10, 0x11]);
        assert!(parse("").is_empty() && parse("I: Bus=0003\nN: Name=\n\nB: KEY=zz").is_empty());
    }

    #[test]
    fn its_raw_devices() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/proc/bus/input/devices", made_up::DEVICES);
        let all = all(&pc);
        pc.put(&format!("{}/hidraw/hidraw7/dev", all[1].device), "1:7");
        pc.put(&format!("{}/hidraw/other/dev", all[1].device), "1:8");
        assert_eq!((raw(&pc, &all[0]), raw(&pc, &all[1])), (vec![], vec!["hidraw7".to_string()]));
    }

    #[test]
    fn rules_are_read_as_they_were_written() {
        let rules = Rules { raw: [(0x054c, 0x0ce6), (0x28de, 0x1142)].into(), makes: true };
        assert_eq!(Rules::read(&rules.text()), rules);
        assert!(rules.text().contains("KERNELS==\"*:054C:0CE6.*\""));
        assert!(Rules::read("# KERNEL==\"uinput\"\nx\n").is_empty());
    }
}
