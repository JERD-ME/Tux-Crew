// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages about what is plugged in: PCI, USB, network, sound, input and batteries.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::*;
use crate::{odd, sound};

pub fn pci_pages(facts: &Facts) -> Vec<Page> {
    let mut groups: Vec<(&str, Page)> = vec![];
    for d in &facts.pci {
        let group = d.kind.get(..2).unwrap_or_default();
        let at = groups.iter().position(|(kind, _)| *kind == group).unwrap_or_else(|| {
            groups.push((group, Page::new("PCI devices", facts.names.class(group))));
            groups.len() - 1
        });
        let s = groups[at].1.section(d.full());
        s.add("Kind", &d.kind_name);
        s.add("Card", &d.board);
        s.add("Address", d.address());
        s.add("ID", format!("{}:{}", d.vendor, d.device));
        let driver = d.driver();
        s.add("Driver", if driver.is_empty() { "None in use" } else { &driver });
        s.add("Revision", text(&d.path.join("revision")).trim_start_matches("0x"));
        let (now, most) = pcie(&d.path);
        s.add("PCIe link", if !now.is_empty() && now != most { format!("{now}, at most {most}") } else { now });
        s.add("IOMMU group", link(&d.path.join("iommu_group")));
    }
    groups.into_iter().map(|(_, page)| page).collect()
}

fn usb_kind(class: &str) -> &'static str {
    match class {
        "01" => word!("Audio"),
        "02" => word!("Communication"),
        "03" => word!("Keyboard, mouse or other input"),
        "06" => word!("Camera"),
        "07" => word!("Printer"),
        "08" => word!("Storage"),
        "09" => word!("Hub"),
        "0a" => word!("Data"),
        "0b" => word!("Smart card"),
        "0e" => word!("Video"),
        "e0" => word!("Bluetooth or wireless"),
        "fe" => word!("Special"),
        "ff" => word!("Maker's own"),
        _ => word!("Other"),
    }
}

pub fn usb_pages(pc: &Pc) -> Vec<Page> {
    let names = Names::read(pc, "usb.ids");
    let mut devices = Page::new("USB devices", "Connected devices");
    let mut hubs = Page::new("USB devices", "Hubs and controllers");
    for d in folder(&pc.path("/sys/bus/usb/devices")) {
        let says = |name: &str| text(&d.join(name));
        let (vendor, product) = (says("idVendor"), says("idProduct"));
        if vendor.is_empty() {
            continue;
        }
        let own = |name: &str| Some(says(name)).filter(|t| !t.is_empty());
        let listed = names.device(&vendor, &product).map(String::from);
        let name = own("product").or(listed).unwrap_or_else(|| format!("Device {vendor}:{product}"));
        let s = if says("bDeviceClass") == "09" { &mut hubs } else { &mut devices }.section(name);
        s.add("Maker", own("manufacturer").or(names.vendor(&vendor).map(String::from)));
        let parts: Vec<PathBuf> = folder(&d).into_iter().filter(|i| i.join("bInterfaceClass").exists()).collect();
        s.add("Kind", once(parts.iter().map(|i| usb_kind(&text(&i.join("bInterfaceClass"))))).join(", "));
        s.add("Speed", own("speed").map(|speed| format!("{speed} Mbit/s")));
        s.add("USB version", says("version"));
        s.add("Power it may draw", says("bMaxPower"));
        s.add("Driver", joined(once(parts.iter().map(|i| link(&i.join("driver")))), ", "));
        s.add("ID", format!("{vendor}:{product}"));
        s.add("Port", name_of(&d));
        // That of a controller is only its place in the PC
        if name_of(&d).starts_with("usb") { s.add("Serial number", says("serial")) } else { s.add_private("Serial number", says("serial")) }
    }
    vec![devices, hubs]
}

/// The addresses of each adapter, with whether they are of the newer kind.
fn addresses(pc: &Pc) -> HashMap<String, Vec<(bool, String)>> {
    let said = odd::json(pc, &["SYSTEM INFO"], 10.0, &["ip", "-j", "addr"], |said| odd::rows_with(said, "ifname")).unwrap_or_default();
    let address = |a: &Value| Some((a["family"] == "inet6", format!("{}/{}", a["local"].as_str()?, a["prefixlen"].as_u64()?)));
    let card = |i: &Value| Some((i["ifname"].as_str()?.into(), i["addr_info"].as_array().into_iter().flatten().filter_map(address).collect()));
    said.as_array().into_iter().flatten().filter_map(card).collect()
}

/// What iw says about the connection of a Wi-Fi adapter.
fn add_wifi(pc: &Pc, s: &mut Section, name: &str) {
    let out = pc.run_for(5.0, ["iw", "dev", name, "link"]).1;
    let get = |key: &str| out.lines().find_map(|line| line.trim_start().strip_prefix(key)?.strip_prefix(": "));
    s.add_private("Network name", get("SSID"));
    s.add("Frequency", get("freq").map(|f| format!("{f} MHz")));
    s.add("Signal", get("signal"));
    s.add("Receive rate", get("rx bitrate"));
    s.add("Send rate", get("tx bitrate"));
}

fn adapter(pc: &Pc, n: &Path, pci: &[Pci], addresses: &[(bool, String)]) -> Page {
    let name = name_of(n);
    let says = |file: &str| text(&n.join(file));
    let real = n.join("device").exists();
    let mut page = Page::new("Network", if real { name.clone() } else { format!("{name} (virtual)") });
    let s = page.section("Connection");
    let place = n.join("device").canonicalize().map(|p| name_of(&p)).unwrap_or_default();
    let chip = pci.iter().find(|d| real && d.address() == place);
    s.add("Adapter", chip.map(Pci::full).or((!real).then(|| "Virtual".into())));
    let wifi = n.join("wireless").exists() || n.join("phy80211").exists();
    s.add(
        "Kind",
        if wifi {
            "Wi-Fi"
        } else if real {
            "Wired"
        } else {
            ""
        },
    );
    let state = says("operstate");
    s.add(
        "State",
        match state.as_str() {
            "up" => "Connected",
            "down" => "Not connected",
            other => other,
        },
    );
    let speed = number(&n.join("speed")).filter(|speed| real && *speed > 0);
    s.add("Speed", speed.map(|speed| format!("{} Mbit/s, {} duplex", crate::words::thousands(speed.into()), says("duplex"))));
    s.add("Driver", link(&n.join("device/driver")));
    s.add("Largest packet (MTU)", says("mtu"));
    s.add_private("MAC address", says("address"));
    for (newer, address) in addresses {
        if *newer { s.add_private("IPv6 address", address) } else { s.add_private("IPv4 address", address) }
    }
    let count = |file: &str| number(&n.join("statistics").join(file)).unwrap_or(0);
    s.add("Received since start-up", human(count("rx_bytes")));
    s.add("Sent since start-up", human(count("tx_bytes")));
    s.add("Errors", count("rx_errors").saturating_add(count("tx_errors")));
    if wifi {
        add_wifi(pc, s, &name);
    }
    if let Some(chip) = chip {
        add_pcie(s, &chip.path);
    }
    page
}

pub fn network_pages(pc: &Pc, pci: &[Pci]) -> Vec<Page> {
    let addresses = addresses(pc);
    let cards = folder(&pc.path("/sys/class/net")).into_iter().filter(|n| name_of(n) != "lo" && n.is_dir());
    let mut pages: Vec<Page> = cards.map(|n| adapter(pc, &n, pci, addresses.get(&name_of(&n)).map_or(&[], Vec::as_slice))).collect();
    pages.sort_by_key(|p| p.title.contains("(virtual)"));

    let mut page = Page::new("Network", "Routing and names");
    let s = page.section("Addresses");
    for line in pc.run_for(5.0, ["ip", "route", "show", "default"]).1.lines() {
        if let ["default", "via", router, "dev", card, ..] = line.split_whitespace().collect::<Vec<_>>()[..] {
            s.add_private(format!("Router ({card})"), router);
        }
    }
    let known = Some(pc.word("/run/systemd/resolve/resolv.conf")).filter(|t| !t.is_empty()).unwrap_or_else(|| pc.word("/etc/resolv.conf"));
    let server = |line: &str| line.strip_prefix("nameserver")?.strip_prefix(char::is_whitespace)?.split_whitespace().next().map(String::from);
    s.add_private("Name servers (DNS)", once(known.lines().filter_map(server)).join(", "));
    s.add_private("Host name", node(pc));
    pages.push(page);
    pages
}

pub fn sound_pages(pc: &Pc) -> Vec<Page> {
    static CARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*([0-9]+) \[\S+\s*\]: (\S+) - (.*)\n\s*(.*)$").expect("a good pattern"));
    let mut page = Page::new("Sound", "Sound devices");
    for m in CARD.captures_iter(&pc.word("/proc/asound/cards")) {
        let s = page.section(&m[3]);
        s.add("Description", m[4].split(" at 0x").next());
        s.add("Driver", &m[2]);
        let parts = folder(&pc.path(format!("/proc/asound/card{}", &m[1])));
        let line = |file: &Path, start: &str| text(file).lines().find_map(|line| line.strip_prefix(start).map(String::from));
        let chips = parts.iter().filter(|f| name_of(f).starts_with("codec")).filter_map(|f| line(f, "Codec: "));
        s.add("Sound chips", joined(chips, ", "));
        let ways = |end: &str| {
            let fits = |f: &&PathBuf| numbered(&name_of(f), "pcm", end).is_some();
            joined(parts.iter().filter(fits).filter_map(|f| line(&f.join("info"), "id: ")), ", ")
        };
        s.add("Outputs", ways("p"));
        s.add("Inputs", ways("c"));
    }
    let out = pc.run_for(5.0, ["pactl", "info"]).1;
    let get = |key: &str| out.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(": "));
    let s = page.section("Sound system");
    s.add_always("Server", get("Server Name"));
    s.add("Version", get("Server Version"));
    s.add("Usual format", get("Default Sample Specification"));
    if let Some(sound) = sound::read(pc) {
        if let Some(out) = sound.plays() {
            let s = page.section("Plays now on");
            add_device(s, &out.name, out.words());
            s.add("Volume", out.volume_words());
            s.add("Sample rate and format", out.format_words());
            s.add("Delay", sound.delay());
            s.add("Dropouts since it was switched on", sound.late.map(|n| n.to_string()));
            s.add("Bluetooth codec", out.codec.clone());
        }
        if let Some(input) = sound.records() {
            let s = page.section("Records now from");
            add_device(s, &input.name, input.words());
            s.add("Volume", input.volume_words());
            s.add("Sample rate and format", input.format_words());
        }
    }
    let at_work = sound::cards_at_work(pc);
    if !at_work.is_empty() {
        page.section("The sound card at work").add("Now", at_work.join("; "));
    }
    vec![page]
}

/// name: as the sound system calls it. One that comes over Bluetooth or the network is often called after its owner, or after another PC.
fn add_device(s: &mut Section, name: &str, words: String) {
    match ["bluez", "raop_", "tunnel"].iter().any(|start| name.starts_with(start)) {
        true => s.add_private("Device", words),
        false => s.add("Device", words),
    }
}

fn add_input(page: &mut Page, block: &str) -> Option<()> {
    let line = |start: &str| block.lines().find_map(|line| line.strip_prefix(start));
    let name = line("N: Name=\"")?.rsplit_once('"')?.0;
    let handlers: Vec<&str> = line("H: Handlers=")?.split_whitespace().map(|h| h.trim_end_matches(|c: char| c.is_ascii_digit())).collect();
    let kinds = [("kbd", "keyboard or buttons"), ("mouse", "mouse or touchpad"), ("js", "game controller")];
    let acts = joined(kinds.iter().filter(|(word, _)| handlers.contains(word)).map(|(_, kind)| *kind), ", ");
    let ids = line("I: ").unwrap_or_default();
    let id = |key: &str| ids.split_whitespace().find_map(|part| part.strip_prefix(key)).unwrap_or_default();
    let bus = id("Bus=");
    let s = if bus == "0005" {
        let s = page.section("Bluetooth device"); // these are often called after their owner
        s.add_private("Name", name);
        s
    } else {
        page.section(name)
    };
    s.add("Acts as", if acts.is_empty() { "other input" } else { &acts });
    s.add(
        "Connected by",
        match bus {
            "0003" => "USB",
            "0005" => "Bluetooth",
            "0011" => "PS/2",
            "0018" => "I2C",
            "0019" => "the PC itself",
            _ => "",
        },
    );
    if !bus.is_empty() {
        s.add("ID", format!("{}:{}", id("Vendor="), id("Product=")));
    }
    Some(())
}

fn add_battery(page: &mut Page, p: &Path) {
    let says = |file: &str| Some(text(&p.join(file))).filter(|t| !t.is_empty());
    let called = joined([says("manufacturer"), says("model_name")].into_iter().flatten(), " ");
    let name = if called.is_empty() { name_of(p) } else { called };
    let s = if name_of(p).starts_with("hid-") || says("scope").as_deref() == Some("Device") {
        // A keyboard, mouse or controller. The name can be that of its owner, or have a serial number in it
        let s = page.section("Battery of a wireless device");
        s.add_private("Name", name);
        s
    } else {
        page.section(name)
    };
    s.add("Kind", says("type"));
    let online = || {
        says("online").and_then(|on| match on.as_str() {
            "1" => Some("Plugged in".into()),
            "0" => Some(word!("Not plugged in").into()),
            _ => None,
        })
    };
    s.add("State", says("status").or_else(online));
    s.add("Charge", says("capacity").map(|n| format!("{n}%")).or_else(|| says("capacity_level")));
    for (kind, unit) in [("energy", "Wh"), ("charge", "Ah")] {
        let size = |end: &str| some_number(&p.join(format!("{kind}_{end}")));
        if let (Some(full), Some(design)) = (size("full"), size("full_design")) {
            let [now, new] = [full, design].map(|n| n as f64 / 1e6);
            let share = i128::from(full) * 100 / i128::from(design);
            s.add("Holds", format!("{now:.1} of {new:.1} {unit} when new ({share}%)"));
        }
    }
    s.add("Charge cycles", some_number(&p.join("cycle_count")));
    s.add("Chemistry", says("technology"));
    s.add_private("Serial number", says("serial_number"));
}

pub fn input_pages(pc: &Pc) -> Vec<Page> {
    let mut page = Page::new("Input and power", "Keyboards, mice and controllers");
    for block in pc.word("/proc/bus/input/devices").split("\n\n") {
        add_input(&mut page, block);
    }
    let mut battery = Page::new("Input and power", "Batteries and power");
    for p in folder(&pc.path("/sys/class/power_supply")) {
        add_battery(&mut battery, &p);
    }
    if battery.sections.is_empty() {
        battery.section("Batteries").add("Batteries", "None found");
    }
    vec![page, battery]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("pactl info", 0, "Server Name: PulseAudio (on PipeWire 1.4.2)\nDefault Sink: speakers")]);
        let cards = " 0 [PCH            ]: HDA-Intel - HDA Intel PCH\n                      HDA Intel PCH at 0xfc080000 irq 100\n \
                     1 [Webcam         ]: USB-Audio - Sample Webcam\n                      A camera at usb-1, high speed\n";
        pc.put("/proc/asound/cards", cards);
        pc.put("/proc/asound/card0/pcm0p/info", "card: 0\nid: ALC1220 Analog\n");
        pc.put("/proc/asound/card0/pcm0c/info", "card: 0\nid: Microphone\n");
        let page = sound_pages(&pc).remove(0);
        let titles: Vec<&str> = page.sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["HDA Intel PCH", "Sample Webcam", "Sound system"]);
        assert_eq!(page.value(None, "Description"), Some("HDA Intel PCH"));
        assert_eq!((page.value(None, "Outputs"), page.value(None, "Inputs")), (Some("ALC1220 Analog"), Some("Microphone")));
        assert_eq!(page.value(None, "Server"), Some("PulseAudio (on PipeWire 1.4.2)"));
    }

    /// Such a device has the name that somebody gave it, or that of another PC.
    #[test]
    fn sound_devices_with_a_name() {
        use crate::sound::tests::{INFO, SINKS, SOURCES};
        for (name, private) in [
            ("alsa_output.pci-0000_0b_00.4.analog-stereo", false),
            ("bluez_output.AA_BB_CC_DD_EE_FF.1", true),
            ("raop_sink.Annas-HomePod.local.192.168.1.7.7000", true),
            ("tunnel.studio.local.alsa_output.pci-0000_00_1f.3", true),
            ("tunnel-sink.tcp:annas-pc", true),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let own = |text: &str| text.replace("alsa_output.pci-0000_0b_00.4.analog-stereo", name).replace("alsa_input.usb-Mic.mono-fallback", name);
            let (info, sinks, sources) = (own(INFO), own(SINKS), own(SOURCES));
            let pc = Pc::pretend(folder.path()).programs(&[
                ("pactl info", 0, &info),
                ("pactl list sinks", 0, &sinks),
                ("pactl list sources", 0, &sources),
                ("pactl", 0, ""),
            ]);
            let page = sound_pages(&pc).remove(0);
            for title in ["Plays now on", "Records now from"] {
                let rows = &page.sections.iter().find(|s| s.title == title).unwrap().rows;
                assert_eq!(rows.iter().find(|r| r.name == "Device").unwrap().private, private, "{title} {name}");
            }
        }
    }

    #[test]
    fn wifi() {
        let folder = tempfile::tempdir().unwrap();
        let link = "Connected to 00:11:22:33:44:55 (on wlp3s0)\n\tSSID: Sample Net\n\tfreq: 5180\n\tsignal: -50 dBm\n\ttx bitrate: 866.7 MBit/s";
        let pc = Pc::pretend(folder.path()).programs(&[("iw dev wlp3s0 link", 0, link)]);
        pc.put("/sys/class/net/wlp3s0/operstate", "up");
        for there in ["device", "wireless"] {
            std::fs::create_dir_all(pc.path("/sys/class/net/wlp3s0").join(there)).unwrap();
        }
        let page = network_pages(&pc, &[]).remove(0);
        assert_eq!((page.value(None, "Kind"), page.value(None, "Frequency")), (Some("Wi-Fi"), Some("5180 MHz")));
        assert!(page.sections[0].rows.iter().any(|r| r.name == "Network name" && r.private));
    }

    #[test]
    fn a_laptop_battery() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        for (file, text) in [("type", "Battery"), ("status", "Discharging"), ("capacity", "80"), ("energy_full", "45600000")] {
            pc.put(&format!("/sys/class/power_supply/BAT0/{file}"), text);
        }
        pc.put("/sys/class/power_supply/BAT0/energy_full_design", "57000000");
        let page = input_pages(&pc).pop().unwrap();
        assert_eq!(page.value(Some("BAT0"), "Holds"), Some("45.6 of 57.0 Wh when new (80%)"));
        assert_eq!((page.value(None, "State"), page.value(None, "Charge")), (Some("Discharging"), Some("80%")));
    }
}
