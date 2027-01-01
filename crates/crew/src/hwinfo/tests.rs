// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Safe to run anywhere: everything reads a made-up PC in a temporary folder.

use super::fake::{Made, answer, bare, made, root_lines, screens, system};
use super::*;
use crate::nvml::Card;
use crate::pc::Clock;
use crate::system::Pm;

fn read(pc: &Pc, root: Option<&Root>) -> Vec<Page> {
    collect(pc, &system(), &screens(), root, &mut |_| {})
}

fn value<'a>(pages: &'a [Page], group: &str, name: &str) -> Option<&'a str> {
    pages.iter().filter(|p| p.group == group).find_map(|p| p.value(None, name))
}

/// The made-up PC with other answers for some programs.
fn answering(made: &Made, other: impl Fn(&[&str]) -> Option<(i32, String)> + Send + Sync + 'static) -> Pc {
    made.pc.clone().answers(move |cmd| other(cmd).or_else(|| answer(cmd)))
}

#[test]
fn without_password() {
    let made = made();
    let mut said = vec![];
    let pages = collect(&made.pc, &system(), &screens(), None, &mut |part| said.push(part.to_string()));
    assert_eq!((said.len(), said[1].as_str()), (14, "kernels"));
    for (group, name, want) in [
        ("Processor", "Design", "Zen 3 (Vermeer)"),
        ("Processor", "Cores", "16"),
        ("Processor", "Threads", "32"),
        ("Processor", "L2", "16 x 512 KB = 8.0 MB, 8-way, 64-byte lines"),
        ("Processor", "L3", "2 x 32.0 MB = 64.0 MB, 16-way, 64-byte lines"),
        ("Processor", "Highest (boost)", "5083 MHz"),
        ("Processor", "Base", "3400 MHz"),
        ("Processor", "Clock driver", "amd-pstate-epp active"),
        ("Processor", "Core 0", "threads 0, 16, 5083 MHz, shares L3 with threads 0-7,16-23, quality rank 1"),
        ("Processor", "Meltdown", "Not affected"),
        ("Motherboard", "Model", "MAG B550 TOMAHAWK (MS-7C91)"),
        ("Motherboard", "Secure Boot", "Off"),
        ("Motherboard", "Unlocks an encrypted drive", "Yes, at the start"),
        ("Memory", "Slots", "2, 1 filled"),
        ("Memory", "Speed in use", "3600 MT/s"),
        ("Memory", "Most the board takes", "128.0 GB"),
        ("Graphics", "Card maker and model", "Micro-Star International Co., Ltd. [MSI] Sample Edition"),
        ("Graphics", "PCIe link now", "PCIe 1.0 x16 (2.5 GT/s)"),
        ("Graphics", "PCIe link at most", "PCIe 4.0 x16 (16.0 GT/s)"),
        ("Graphics", "Driver version", "575.64.05"),
        ("Graphics", "CUDA version", "13.1"),
        ("Graphics", "Largest memory window (BAR)", "16.0 GB"),
        ("Graphics", "Outputs", "DP-1 (connected), HDMI-A-1 (disconnected)"),
        ("Graphics", "VBIOS version", "94.06.2F.00.9A"),
        ("Displays", "Picture", "2560 x 1440 at 164.96 Hz"),
        ("Graphics", "Performance state", "P8"),
        ("Graphics", "Clocks event reason software power cap", "Not Active"),
        ("Graphics", "Memory at 7501 MHz", "Graphics 210 MHz to 2130 MHz, 3 steps"),
        ("Graphics", "Memory at 405 MHz", "Graphics 420 MHz"),
        ("Graphics", "PID 4242", "/usr/bin/secret-app, graphics, 512 MiB"),
        ("Graphics", "PID 77", "/opt/My render/render, compute and graphics"),
        ("Displays", "HDR", "enabled"),
        ("Displays", "Fastest listed mode", "2560 x 1440 at 165 Hz"),
        ("Displays", "Preferred mode", "2560 x 1440 at 60 Hz"),
        ("Displays", "Refresh range", "48 to 165 Hz"),
        ("Displays", "Model", "FAST-27"),
        ("Displays", "HDR formats", "HDR10 (PQ)"),
        ("Displays", "Brightest small area", "400 nits"),
        ("Displays", "FreeSync range", "48 to 165 Hz"),
        ("Displays", "Sizes it accepts", "2560x1440, 1920x1080"),
        ("Drives", "Firmware", "620361WD"),
        ("Drives", "Size", "1.8 TB (2,000 GB as sold)"),
        ("Drives", "PCIe link now", "PCIe 4.0 x4 (16.0 GT/s)"),
        ("Drives", "Wear, hours and errors", PASSWORD),
        ("Network", "Speed", "2,500 Mbit/s, full duplex"),
        ("USB devices", "Kind", "Keyboard, mouse or other input"),
        ("System", "Running for", "1 day 2 h 3 min"),
        ("Overview", "Memory", "12.2 GB of 31.2 GB (38%)"),
    ] {
        assert_eq!(value(&pages, group, name), Some(want), "{group}: {name}");
    }
    assert_eq!(value(&pages, "Motherboard", "Revision"), None); // "Default string"
    // What runs on the graphics card is not a spec, so it isn't in the file, and what was typed behind the program is nowhere
    let saved = report(&made.pc, &pages, true, &Reading::default());
    assert!(!saved.contains("secret-app") && !saved.contains("4242") && !saved.contains("Processes"), "{saved}");
    assert!(saved.contains("Memory at 405 MHz"));
}

#[test]
fn memory_profiles() {
    let got = memory::ddr4_chip(&fake::spd());
    let get = |title: &str, name: &str| got.iter().find(|s| s.title == title).and_then(|s| s.value(name)).unwrap_or_default();
    assert_eq!(get("Standard profile (JEDEC)", "Speed"), "DDR4-2666");
    assert_eq!(get("Standard profile (JEDEC)", "Timings (CL-RCD-RP-RAS-RC)"), "19-19-19-43-61");
    assert_eq!((get("XMP profile 1", "Speed"), get("XMP profile 1", "Voltage")), ("DDR4-3600", "1.35 V"));
    assert!(get("XMP profile 1", "Timings (CL-RCD-RP-RAS-RC)").starts_with("18-22-22-42-"));
    assert_eq!(get("From the module's own chip", "Memory chips made by"), "Samsung");
    assert_eq!(get("From the module's own chip", "Made in"), "week 15 of 2022");
    assert_eq!(get("From the module's own chip", "Part number"), "F4-3600C18-16GTZN");
    assert!(memory::ddr4_chip(&[0x12; 512]).is_empty());
}

#[test]
fn with_password_and_export() {
    let made = made();
    let root = root_details(&root_lines());
    let pages = read(&made.pc, Some(&root));
    assert_eq!(value(&pages, "Memory", "Slots"), Some("4, 2 filled"));
    assert!(pages.iter().any(|p| p.title == "P0 CHANNEL A DIMM 1: 16 GB"));
    assert_eq!(value(&pages, "Drives", "Wear"), Some("2% of its rated life used"));
    assert_eq!(value(&pages, "Drives", "Written"), Some(human(60_000_000u64 * 512_000).as_str()));
    assert_eq!(value(&pages, "Motherboard", "Characteristics"), Some("PCI is supported, UEFI is supported"));
    assert!(pages.iter().any(|p| p.sections.iter().any(|s| s.title == "System Slot: PCIEX16")));
    let (open, hidden) = (report(&made.pc, &pages, true, &Reading::default()), report(&made.pc, &pages, false, &Reading::default()));
    for word in ["SN-", "aa:bb:cc", "192.168.1", "aaaaaaaa-", "GPU-1111", "AAAA-BBBB", "sample-pc"] {
        assert!(open.contains(word), "{word}");
        assert!(!hidden.contains(word), "{word}");
    }
    assert!(hidden.contains("MAG B550 TOMAHAWK (MS-7C91)"));
    assert!(hidden.starts_with("Tux Crew: System info\n"));
}

/// Bluetooth devices are often called after their owner, and disks after what is on them.
#[test]
fn names_that_people_gave_stay_out_of_the_export() {
    let made = made();
    let devices = made.pc.read("/proc/bus/input/devices").unwrap();
    let own = "I: Bus=0005 Vendor=004c Product=2014 Version=0001\nN: Name=\"Alex's AirPods (AVRCP)\"\nH: Handlers=kbd event9";
    made.put("/proc/bus/input/devices", format!("{}\n\n{own}", devices.trim()));
    let disks = r#"{"blockdevices": [{"name": "nvme0n1", "type": "disk", "size": 2, "children": [
        {"name": "nvme0n1p1", "type": "part", "size": 1, "fstype": "ext4", "label": "Alex photos", "mountpoint": "/run/media/me/Alex photos"},
        {"name": "nvme0n1p2", "type": "part", "size": 1, "fstype": "vfat", "partlabel": "EFI System Partition", "mountpoint": "/boot/efi"},
        {"name": "nvme0n1p3", "type": "part", "size": 1, "fstype": "ext4", "partlabel": "Alex games", "mountpoint": "/mnt/Alex games"},
        {"name": "nvme0n1p4", "type": "part", "size": 1, "fstype": "ext4", "mountpoint": "/srv/Alex films"}]}]}"#;
    let pc = answering(&made, |cmd| (cmd[0] == "lsblk").then(|| (0, disks.into())));
    let pages = read(&pc, None);
    let (shown, hidden) = (report(&pc, &pages, true, &Reading::default()), report(&pc, &pages, false, &Reading::default()));
    assert_eq!(shown.matches("Alex").count(), 6);
    assert!(!hidden.contains("Alex"));
    for stays in ["Bluetooth", "Fast Mouse", "EFI System Partition", "at /boot/efi"] {
        assert!(hidden.contains(stays), "{stays}");
    }
}

/// As on RHEL 8. It refuses the whole question if there is one name in it that it doesn't know.
#[test]
fn an_lsblk_that_knows_less() {
    let made = made();
    let disks = r#"{"blockdevices": [{"name": "nvme0n1", "type": "disk", "size": 2, "children": [
        {"name": "nvme0n1p1", "type": "part", "size": 1, "fstype": "xfs", "mountpoint": "/"}]}]}"#;
    let pc = answering(&made, |cmd| {
        let knows = || !["FSVER", "FSUSED", "FSSIZE", "MOUNTPOINTS"].iter().any(|name| cmd.last().is_some_and(|names| names.contains(name)));
        (cmd[0] == "lsblk").then(|| if knows() { (0, disks.into()) } else { (1, "lsblk: unknown column".into()) })
    });
    let text = report(&pc, &read(&pc, None), true, &Reading::default());
    assert!(text.contains("Holds the system") && text.contains("Partitions") && text.contains("xfs"), "{text}");
}

/// Linux gives it the name of the device, and macOS calls keyboards after their owner.
#[test]
fn the_battery_of_a_bluetooth_device() {
    let made = made();
    for (name, model) in [("hid-11:22:33:44:55:66-battery", "Alex's Magic Keyboard"), ("BAT0", "Sample Cell 45")] {
        made.fill(&format!("/sys/class/power_supply/{name}"), &[("type", "Battery"), ("model_name", model), ("capacity", "80")]);
    }
    let pages = read(&made.pc, None);
    assert!(report(&made.pc, &pages, true, &Reading::default()).contains("Alex's Magic Keyboard"));
    let hidden = report(&made.pc, &pages, false, &Reading::default());
    assert!(!hidden.contains("Alex") && hidden.contains("Sample Cell 45"));
    assert_eq!(hidden.matches("80%").count(), 3); // the PC's own one is in the overview as well
}

/// One that says neither maker nor model has its serial number in the name.
#[test]
fn the_battery_of_a_wireless_controller() {
    let (made, clock, mut sensors) = (made(), Clock::default(), Sensors::default());
    made.fill("/sys/class/power_supply/steam-controller-FXA9902B02D7F-battery", &[("type", "Battery"), ("scope", "Device"), ("capacity", "60")]);
    made.fill("/sys/class/hwmon/hwmon7", &[("name", "steam_controller_FXA9902B02D7F_battery"), ("in0_input", "3000")]);
    let pc = made.pc.clone().with_clock(&clock);
    let live = Reading { all: sensors.read(&pc, None), at: 0.0 };
    let pages = read(&made.pc, None);
    assert_eq!(report(&made.pc, &pages, true, &live).matches("FXA9902B02D7F").count(), 2);
    let hidden = report(&made.pc, &pages, false, &live);
    assert!(!hidden.contains("FXA9902B02D7F") && hidden.contains("60%") && hidden.contains("Battery of a wireless device"), "{hidden}");
}

/// Laptops have their selling name where others have the version of the PC.
#[test]
fn the_version_of_the_bios() {
    let made = made();
    made.put("/sys/class/dmi/id/product_version", "Sample Book X1 Gen 10\n");
    assert_eq!(value(&read(&made.pc, None), "Overview", "BIOS"), Some("A.F0 of 05/20/2025"));
}

fn named(home: &str, host: &str, id: &str) -> (tempfile::TempDir, Pc) {
    let folder = tempfile::tempdir().unwrap();
    let mut pc = Pc::pretend(folder.path());
    pc.home = home.into();
    pc.put("/proc/sys/kernel/hostname", host);
    pc.put("/etc/os-release", format!("ID={id}\n"));
    (folder, pc)
}

#[test]
fn what_the_export_hides_in_other_texts() {
    let (_folder, pc) = named("/home/someone", "sample-pc", "arch");
    for (text, secrets) in [
        ("root=/dev/disk/by-partuuid/1a2b3c4d-02 ro", &["1a2b3c4d"][..]),
        ("netroot=iscsi:alex:letmein@192.168.1.5::3260::iqn.2020-01.lan.nas:pc quiet", &["alex", "letmein", "nas"]),
        ("rd.iscsi.username=alex rd.iscsi.password=letmein iscsi_password=letmein quiet", &["alex", "letmein"]),
        ("BOOTIF=01-aa-bb-cc-dd-ee-ff quiet", &["ff"]),
        ("root=cifs://alex:letmein@10.0.0.5/pc cifsuser=alex cifspass=letmein nameserver=10.0.0.1 quiet", &["alex", "letmein", "10.0"]),
        ("raop_sink.Alexs-Speaker.local.192.168.1.7.7000", &["Alexs", "192.168"]),
        ("tunnel.alex-pc.local.alsa_output.pci-0000_00_1f.3", &["alex"]),
        ("reached over 192.168.1.7", &["192.168"]),
        ("alsa_output.usb-Maker_Headset_SN12345-00.analog", &["SN12345"]),
        ("bluez_output.AA_BB_CC_DD_EE_FF.1", &["AA_BB"]),
        ("server fe80::1234:5678, 2001:db8::1 quiet", &["fe80", "5678", "2001", "db8"]),
        ("/dev/mapper/vg-sample--pc on Sample-PC quiet", &["sample", "Sample"]),
    ] {
        let hidden = scrub(&pc, text);
        assert!(!secrets.iter().any(|s| hidden.contains(s)), "{hidden}");
        assert_eq!(text.contains("quiet"), hidden.contains("quiet"), "{hidden}");
    }
    for text in ["Driver 575.64.05, firmware 6.0.1.2", "0000:0a:00.0", "at 12:30:45", "std::fs"] {
        assert_eq!(scrub(&pc, text), text);
    }
}

#[test]
fn short_account_names() {
    for (name, text, hidden) in [
        ("jo", "/home/jo/Games", "/home/(hidden)/Games"),
        ("jo", "Disk (/home/jo)", "Disk (/home/(hidden))"),
        ("jo", "/run/media/jo", "/run/media/(hidden)"),
        ("jo", "/home/jo2/x, /home/jo.old, Major /major", "/home/jo2/x, /home/jo.old, Major /major"),
        ("a", "/usr/bin/a b, /usr/a/b a", "/usr/bin/(hidden) b, /usr/(hidden)/b a"),
        ("s", "500 MB/s, 8 GT/s", "500 MB/s, 8 GT/s"),
        ("s", "PCIe 4.0 x16 (16.0 GT/s)", "PCIe 4.0 x16 (16.0 GT/s)"),
        ("s", "swap=/home/s/swap at /home/s, 5 MB/s", "swap=/home/(hidden)/swap at /home/(hidden), 5 MB/s"),
        ("", "Disk (/) at / and /x", "Disk (/) at / and /x"),
    ] {
        let home = if name.is_empty() { "/".into() } else { format!("/home/{name}") };
        let (_folder, pc) = named(&home, "sample-pc", "arch");
        assert_eq!(scrub(&pc, text), hidden);
    }
}

#[test]
fn drive_names_with_a_comma() {
    let (_folder, pc) = named("/home/alex", "sample-pc", "arch");
    for text in [
        "Disk (/media/Kids, 2020)",
        "at /run/media/Kids, 2020/Alex",
        "/dev/sdb1 at /media/Kids, 2020 and more",
        "at /media/Kids\n2020",
        "at /mnt/Kids, 2020",
    ] {
        assert!(!scrub(&pc, text).contains("2020"), "{text}");
    }
    let mut page = Page::new("Drives", "x");
    page.section("Parts").add("sdb1 (/media/Kids, 2020)", "ext4, 5 GB");
    let hidden = report(&pc, &[page], false, &Reading::default());
    assert!(hidden.contains("(/media/(hidden)):") && hidden.contains("ext4, 5 GB"), "{hidden}");
}

/// An eMMC chip has two small areas for starting, and ZFS and bcache make drives that are inside others.
#[test]
fn parts_of_chips_are_no_drives() {
    let made = made();
    let names = ["mmcblk0", "bcache0", "zd0", "mmcblk0boot0", "mmcblk0boot1", "mmcblk0rpmb", "md127", "dm-0"];
    for name in names {
        made.put(&format!("/sys/block/{name}/size"), "61071360\n");
    }
    let pages = read(&made.pc, None);
    let shown = |name: &&str| pages.iter().any(|p| p.group == "Drives" && p.title.starts_with(&format!("{name} ")));
    assert_eq!(names.into_iter().filter(shown).collect::<Vec<_>>(), ["mmcblk0"]);
}

/// Debian keeps the settings of removed packages, and lists them as well.
#[test]
fn packages() {
    let made = made();
    let system = System { name: "Ubuntu 26.04".into(), pm: Pm::Apt, ..System::default() };
    for (code, packages, apps) in [(0, Some("3"), Some("2")), (1, None, None)] {
        let pc = answering(&made, move |cmd| match cmd[0] {
            "dpkg-query" => Some((code, if code == 0 { "ii \nrc \nii \nhi \n".into() } else { String::new() })),
            "flatpak" => Some((code, if code == 0 { "org.example.A\norg.example.B\n".into() } else { String::new() })),
            _ => None,
        });
        let pages = collect(&pc, &system, &screens(), None, &mut |_| {});
        assert_eq!((value(&pages, "System", "Packages"), value(&pages, "System", "Flatpak apps")), (packages, apps));
    }
}

/// The usual name of a new Fedora is "fedora". That says nothing about anybody.
#[test]
fn a_pc_that_has_the_name_of_its_system() {
    for (name, id, hidden) in [("fedora", "fedora", false), ("debian.lan", "debian", false), ("localhost", "arch", false), ("alexpc", "fedora", true)]
    {
        let (_folder, pc) = named("/home/someone", name, id);
        let text = format!("{} Linux 45", crate::words::capital(name.split('.').next().unwrap()));
        assert_eq!(scrub(&pc, &text).contains(HIDDEN), hidden, "{text}");
    }
}

/// The value of each sensor by group and name.
fn values(sensors: &[Sensor]) -> BTreeMap<(&str, &str), f64> {
    sensors.iter().map(|s| ((s.group.as_str(), s.name.as_str()), s.value)).collect()
}

/// Drivers of many modems and phones never say "up", only that they don't know.
#[test]
fn traffic_of_a_modem() {
    let (made, clock, mut sensors) = (made(), Clock::default(), Sensors::default());
    let pc = made.pc.clone().with_clock(&clock);
    for (state, counted) in [("up", true), ("unknown", true), ("down", false), ("dormant", false)] {
        made.put("/sys/class/net/enp5s0/operstate", format!("{state}\n"));
        sensors.read(&pc, None);
        clock.forward(2.0);
        assert_eq!(sensors.read(&pc, None).iter().any(|s| s.group == "Network (enp5s0)"), counted, "{state}");
        clock.forward(2.0);
    }
}

/// Their memory has the same name in both, but each has a counter of its own.
#[test]
fn two_processors() {
    let (made, clock, mut sensors) = (made(), Clock::default(), Sensors::default());
    let pc = made.pc.clone().with_clock(&clock);
    let says = |lines: [&str; 4]| lines.map(String::from).to_vec();
    sensors.read(&pc, Some(&mut || says(["package-0 1000000", "dram 5000000000", "package-1 2000000", "dram 61000000000"])));
    clock.forward(2.0);
    let found = sensors.read(&pc, Some(&mut || says(["package-0 201000000", "dram 5040000000", "package-1 102000000", "dram 61050000000"])));
    let got: Vec<(&str, f64)> = found.iter().filter(|s| s.unit == "W" && s.group == "Processor").map(|s| (s.name.as_str(), s.value)).collect();
    assert_eq!(got, [("Power (whole chip)", 100.0), ("Power (dram)", 20.0), ("Power (whole chip) 2", 50.0), ("Power (dram) 2", 25.0)]);
}

#[test]
fn threads_that_are_turned_off() {
    let made = made();
    for n in 16..32 {
        made.put(&format!("/sys/devices/system/cpu/cpu{n}/online"), "0\n");
    }
    let page = cpu_pages(&made.pc).remove(0);
    let get = |name: &str| page.value(Some("Processor"), name).unwrap_or_default();
    assert_eq!((get("Threads"), get("Threads that are turned off")), ("16", "16"));
}

/// The admin helper has only one step at a time, so the meter isn't read during a long one.
#[test]
fn the_power_after_a_pause() {
    let (made, clock, mut sensors) = (made(), Clock::default(), Sensors::default());
    let pc = made.pc.clone().with_clock(&clock);
    let says = |sensors: &mut Sensors, line: &str| {
        let found = sensors.read(&pc, Some(&mut || vec![line.into()]));
        found.iter().find(|s| s.name == "Power (whole chip)").map(|s| s.value)
    };
    assert_eq!(says(&mut sensors, "package-0 1000000"), None);
    for _ in 0..50 {
        clock.forward(2.0);
        assert!(sensors.read(&pc, None).iter().all(|s| s.name != "Power (whole chip)"));
    }
    clock.forward(2.0);
    // the mean of all that time isn't what it takes now
    assert_eq!(says(&mut sensors, "package-0 5101000000"), None);
    clock.forward(2.0);
    assert_eq!(says(&mut sensors, "package-0 5201000000"), Some(50.0));
}

#[test]
fn sensors() {
    let (made, clock, mut sensors) = (made(), Clock::default(), Sensors::default());
    let pc = made.pc.clone().with_clock(&clock);
    sensors.read(&pc, Some(&mut || vec!["package-0 1000000".into()]));
    clock.forward(2.0);
    made.put("/proc/stat", "cpu  150 0 150 900 0 0 0 0 0 0\n");
    made.put("/sys/class/hwmon/hwmon0/temp1_input", "70000\n");
    let found = sensors.read(&pc, Some(&mut || vec!["package-0 201000000".into()]));
    let get = |group: &str, name: &str| found.iter().find(|s| s.group == group && s.name == name);
    let heat = get("Processor", "Temperature (Tctl)").unwrap();
    assert_eq!((heat.value, heat.low, heat.high), (70.0, 52.125, 70.0));
    let power = get("Processor", "Power (whole chip)").unwrap();
    assert_eq!(power.show(power.value), "100.0 W");
    assert_eq!(get("Processor", "Load").unwrap().value, 50.0);
    clock.forward(3600.0);
    made.put("/proc/stat", "cpu  250 0 250 1900 0 0 0 0 0 0\n");
    assert!(sensors.read(&pc, None).iter().all(|s| s.group != "Processor" || s.name != "Load")); // the mean of the hour isn't the load of now
    assert_eq!(get("Processor", "Fastest core").unwrap().value, 3550.0);
    assert_eq!(get("Processor", "Chiplet 1 (Tccd1)").unwrap().value, 48.0);
    assert_eq!(get("NVIDIA GeForce RTX 3060", "Power").unwrap().value, 35.12);
    assert!(get("NVIDIA GeForce RTX 3060", "Memory controller load").is_none()); // it didn't say
    assert!(get("WD_BLACK SN850X 2000GB", "Temperature").unwrap().note.contains("limit 82 °C"));
    assert!(missing_sensors(&pc, &found).contains("nct6775"));
    let text = report(&pc, &[], false, &Reading { all: found, at: pc.now() - 3600.0 });
    let read = crate::text::date(pc.now() - 3600.0, "%Y-%m-%d %H:%M");
    assert!(
        text.contains("70.0 °C, 52.1 °C, 70.0 °C") && text.contains(&format!("==== Sensors, read {read}: value, lowest, highest ====")),
        "{text}"
    );
}

/// Many distros keep it in a package of its own. The driver itself still knows a lot.
#[test]
fn an_nvidia_card_without_the_program_nvidia_smi() {
    let made = made();
    let pages = read(&answering(&made, |cmd| (cmd[0] == "nvidia-smi").then(|| (127, String::new()))), None);
    let section = pages.iter().flat_map(|p| &p.sections).find(|s| s.title == "NVIDIA driver").unwrap();
    let rows: Vec<(&str, &str)> = section.rows.iter().map(|r| (r.name.as_str(), r.value.as_str())).collect();
    let want = [("Video memory", "12.0 GB"), ("Power limit", "285 W"), ("Highest clock", "2,100 MHz"), ("Highest memory clock", "7,501 MHz")];
    assert_eq!(rows[..4], want);
    assert!(rows[4].0 == "More details" && rows[4].1.contains("nvidia-smi"));
}

/// Two drives and two graphics cards of the same model keep their own values.
#[test]
fn twins() {
    let folder = tempfile::tempdir().unwrap();
    let pc = Pc::pretend(folder.path());
    let point = |path: &str, target: &str| {
        std::fs::create_dir_all(pc.path(path).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(pc.path(target), pc.path(path)).unwrap();
    };
    for n in 0..2 {
        let (name, device) = (format!("nvme{n}n1"), format!("/sys/devices/nvme{n}"));
        pc.put(&format!("{device}/model"), "SSD X\n");
        pc.put(&format!("{device}/{name}/size"), "1000\n");
        pc.put(&format!("{device}/{name}/stat"), "1 1 1 1 1 1 1 1 1 1 1\n");
        point(&format!("{device}/{name}/device"), &device);
        point(&format!("/sys/block/{name}"), &format!("{device}/{name}"));
        let chip = format!("/sys/class/hwmon/hwmon{}", 1 - n); // numbered the other way round
        pc.put(&format!("{chip}/name"), "nvme\n");
        pc.put(&format!("{chip}/temp1_input"), format!("{}000\n", 40 + n));
        point(&format!("{chip}/device"), &device);
    }
    for (file, text) in [("size", "1000"), ("hidden", "1"), ("device/model", "SSD X")] {
        pc.put(&format!("/sys/block/nvme0c0n1/{file}"), text);
    }
    let card = |address: &str, heat| Card { name: "RTX".into(), address: address.into(), heat: Some(heat), ..Card::default() };
    let made = fake::made(); // only for its cards, which go away with it
    made.with_cards(vec![card("0000:01:00.0", 50), card("0000:02:00.0", 60)]);
    let clock = Clock::default();
    let (pc, mut sensors) = (pc.with_clock(&clock), Sensors::default());
    sensors.read(&pc, None);
    clock.forward(2.0);
    let found = sensors.read(&pc, None);
    let got = values(&found);
    assert_eq!(got.len(), found.len());
    assert_eq!((got[&("SSD X (nvme0n1)", "Temperature 1")], got[&("SSD X (nvme1n1)", "Temperature 1")]), (40.0, 41.0));
    assert!(got.contains_key(&("SSD X (nvme1n1)", "Writing")));
    assert_eq!((got[&("RTX", "Temperature")], got[&("RTX 2", "Temperature")]), (50.0, 60.0));
    // the first one sleeps, and isn't asked
    made.with_cards(vec![card("0000:02:00.0", 61)]);
    clock.forward(2.0);
    let found = sensors.read(&pc, None);
    let got = values(&found);
    assert_eq!((got.get(&("RTX", "Temperature")), got[&("RTX 2", "Temperature")]), (None, 61.0));
}

/// The second card of a laptop rests or sleeps, and the one in the processor is still the same.
#[test]
fn a_card_that_rests_keeps_its_name() {
    let folder = tempfile::tempdir().unwrap();
    let pc = Pc::pretend(folder.path());
    for n in 0..2 {
        let chip = format!("/sys/class/hwmon/hwmon{n}");
        pc.put(&format!("{chip}/name"), "amdgpu\n");
        pc.put(&format!("{chip}/temp1_input"), format!("{}000\n", 40 + n));
        pc.put(&format!("{chip}/device/gpu_busy_percent"), "0\n");
    }
    let state = "/sys/class/hwmon/hwmon0/device/power";
    pc.put(&format!("{state}/control"), "auto\n");
    pc.put(&format!("{state}/runtime_status"), "active\n");
    let clock = Clock::default();
    let (pc, mut sensors) = (pc.with_clock(&clock), Sensors::default());
    for sleeps in [false, false, true] {
        if sleeps {
            pc.put(&format!("{state}/runtime_status"), "suspended\n");
        }
        clock.forward(2.0);
        let found = sensors.read(&pc, None);
        let got = values(&found);
        assert_eq!(got.get(&("Graphics (AMD) 2", "Temperature 1")), Some(&41.0), "{found:#?}");
        assert_eq!(got.get(&("Graphics (AMD)", "Temperature 1")), (!sleeps).then_some(&40.0));
    }
}

#[test]
fn modules_whose_profiles_nobody_can_read() {
    let folder = tempfile::tempdir().unwrap();
    let pc = Pc::pretend(folder.path());
    let said = |pc: &Pc| {
        let page = memory::memory_pages(pc, &Facts::new(pc, &System::default(), &[], None)).pop().unwrap();
        page.value(None, "Profiles").unwrap().to_string()
    };
    assert!(said(&pc).contains("isn't active"), "{}", said(&pc));
    pc.put("/sys/bus/i2c/drivers/spd5118/1-0051/name", "spd5118");
    assert!(said(&pc).contains("DDR4"), "{}", said(&pc));
}

/// No files and no programs: fewer lines, no errors.
#[test]
fn nothing_there() {
    let folder = tempfile::tempdir().unwrap();
    let pc = Pc::pretend(folder.path());
    let pages = collect(&pc, &system(), &[], None, &mut |_| {});
    Sensors::default().read(&pc, None);
    let text = report(&pc, &pages, true, &Reading::default());
    assert!(text.lines().any(|line| line.starts_with("  Model:") && line.ends_with(NONE)), "{text}");
    assert_eq!(value(&pages, "System", "Running for"), None);
    assert!(missing_sensors(&pc, &[]).is_empty());
}

/// Some distros keep the lists of names packed.
#[test]
fn packed_lists_of_names() {
    let made = made();
    let list = made.pc.path("/usr/share/hwdata/pci.ids");
    let there = std::process::Command::new("gzip").arg(&list).status().is_ok_and(|s| s.success());
    if !there {
        return; // no gzip on this PC
    }
    let pc = made.pc.clone().with_env("PATH", "/usr/bin:/bin");
    let names = Names::read(&pc, "pci.ids");
    assert_eq!((names.vendor("10de"), names.device("10de", "2503")), (Some("NVIDIA Corporation"), Some("GA106 [GeForce RTX 3060]")));
    assert_eq!((names.class("0301"), names.class("ff00")), ("Display controller".into(), "Class ff00".into()));
}

#[test]
fn kernels_and_which_one_starts() {
    let made = made();
    for version in ["6.17.9-300.fc43.x86_64", "6.17.1-300.fc43.x86_64"] {
        made.put(&format!("/usr/lib/modules/{version}/modules.dep"), "");
    }
    made.put("/proc/sys/kernel/osrelease", "6.17.9-300.fc43.x86_64\n");
    let rows = |root: Option<&Root>| {
        let pages = read(&made.pc, root);
        let page = pages.iter().find(|p| p.title == "Start and kernels").unwrap();
        page.sections.iter().flat_map(|s| s.rows.iter().map(|r| format!("{}: {}", r.name, r.value))).collect::<Vec<_>>()
    };
    let without = rows(None);
    assert!(without.contains(&format!("Kernel it starts by default: {PASSWORD}")), "{without:?}");
    assert_eq!(without[without.len() - 2..], ["6.17.9-300.fc43.x86_64: Running now", "6.17.1-300.fc43.x86_64: Installed"]);
    let root = root_details(&["@@ boot".into(), "6.17.1-300.fc43.x86_64".into(), "@@ dmi".into()]);
    let with = rows(Some(&root));
    assert!(with.contains(&"Kernel it starts by default: 6.17.1-300.fc43.x86_64".into()), "{with:?}");
    assert_eq!(with.last().unwrap(), "6.17.1-300.fc43.x86_64: Starts by default");
}

// ---------- ARM ---------------------------------------------------------------

/// A Raspberry Pi 5. It has no BIOS, and its processor says its name only as a number, which lscpu knows.
fn board() -> (Made, Pc) {
    let made = bare();
    let features = "fp asimd evtstrm aes pmull sha1 sha2 crc32 atomics fphp asimdhp cpuid asimdrdm lrcpc dcpop asimddp";
    let thread = |n: usize| {
        format!("processor\t: {n}\nBogoMIPS\t: 108.00\nFeatures\t: {features}\nCPU implementer\t: 0x41\nCPU part\t: 0xd0b\nCPU revision\t: 1\n\n")
    };
    made.put("/proc/cpuinfo", (0..4).map(thread).collect::<String>() + "Revision\t: c04170\nSerial\t\t: 10000000abcdef01\nModel\t\t: x\n");
    for n in 0..4 {
        let place = format!("/sys/devices/system/cpu/cpu{n}");
        let (core, siblings) = (n.to_string(), n.to_string());
        made.fill(&format!("{place}/topology"), &[("core_id", &core), ("physical_package_id", "0"), ("thread_siblings_list", &siblings)]);
        made.fill(&format!("{place}/cpufreq"), &[("cpuinfo_max_freq", "2400000"), ("scaling_driver", "cpufreq-dt")]);
    }
    made.put("/sys/devices/system/cpu/smt/control", "notimplemented\n");
    made.put("/proc/device-tree/model", "Raspberry Pi 5 Model B Rev 1.0\0");
    made.put("/proc/device-tree/serial-number", "10000000abcdef01\0");
    made.fill("/sys/class/hwmon/hwmon0", &[("name", "cpu_thermal"), ("temp1_input", "48800")]);
    let says = "Architecture:             aarch64\n  CPU op-mode(s):         32-bit, 64-bit\nVendor ID:                ARM\n  \
                BIOS Model name:        x\n  Model name:             Cortex-A76\n    Model:                1\n    Stepping:             r4p1\n";
    let pc = answering(&made, move |cmd| (cmd == ["lscpu"]).then(|| (0, says.into())));
    (made, pc)
}

#[test]
fn an_arm_board() {
    let (_made, pc) = board();
    let pages = read(&pc, None);
    for (group, name, want) in [
        ("Processor", "Name", "Cortex-A76"),
        ("Processor", "Maker", "ARM"),
        ("Processor", "Cores", "4"),
        ("Processor", "Threads", "4"),
        ("Processor", "Two threads per core (SMT)", "Not supported"),
        ("Processor", "Highest (boost)", "2400 MHz"),
        ("Processor", "Vector and maths", "NEON, NEON half precision, Dot product, Atomics (LSE), CRC32"),
        ("Processor", "Encryption", "AES, PMULL, SHA-1, SHA-2"),
        ("Motherboard", "Model", "Raspberry Pi 5 Model B Rev 1.0"),
        ("Motherboard", "Start-up mode", "The board's own firmware, without UEFI"),
        ("Motherboard", "Secure Boot", "Not possible without UEFI"),
    ] {
        assert_eq!(value(&pages, group, name), Some(want), "{group}: {name}");
    }
    let page = pages.iter().find(|p| p.group == "Processor").unwrap();
    assert_eq!((page.title.as_str(), page.value(None, "Protection"), page.value(None, "Power and clocks")), ("Cortex-A76", None, None));
    let hidden = |p: &Page| p.sections.iter().flat_map(|s| &s.rows).any(|row| row.value.contains("abcdef01") && !row.private);
    assert!(!pages.iter().any(hidden), "the serial number is private");
}

/// Fast and slow cores together. Each cluster counts its cores from 0.
#[test]
fn arm_with_several_kinds_of_cores() {
    let made = bare();
    for (n, core) in [0, 1, 2, 3, 0, 1, 0, 1].into_iter().enumerate() {
        let (core, n) = (core.to_string(), n.to_string());
        let place = format!("/sys/devices/system/cpu/cpu{n}/topology");
        made.fill(&place, &[("core_id", &core), ("physical_package_id", "-1"), ("thread_siblings_list", &n)]);
    }
    assert_eq!(cores(&made.pc).into_keys().collect::<Vec<_>>(), (0..8).map(|n| (0, n)).collect::<Vec<_>>());
    let says = "Vendor ID:  ARM\n  Model name:  Cortex-A55\n  Model name:  Cortex-A76\n  Model name:  Cortex-A76\n  Model name:  -\n";
    let pc = answering(&made, move |cmd| (cmd == ["lscpu"]).then(|| (0, says.into())));
    assert_eq!(cpu_name(&pc), "Cortex-A55 + Cortex-A76");
}

/// Their processors have many places that are measured. The hottest one counts.
#[test]
fn heat_of_arm_processors() {
    let made = bare();
    for (n, (name, value)) in
        [("package_thermal", "61000"), ("bigcore0_thermal", "66000"), ("littlecore_thermal", "60000"), ("gpu_thermal", "80000")].iter().enumerate()
    {
        made.fill(&format!("/sys/class/hwmon/hwmon{n}"), &[("name", name), ("temp1_input", value)]);
    }
    assert_eq!(processor_heat(&made.pc), [66.0]);
    let found = Sensors::default().read(&made.pc, None);
    let groups: Vec<&str> = found.iter().map(|s| s.group.as_str()).collect();
    assert_eq!(groups, ["Processor (package)", "Processor (bigcore0)", "Processor (littlecore)", "gpu_thermal"]);
    made.fill("/sys/class/hwmon/hwmon4", &[("name", "coretemp"), ("temp1_input", "50000")]);
    assert_eq!(processor_heat(&made.pc), [50.0, 66.0]);
}
