// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What is in the made-up PC, as files of the kernel. Written by hand, not a copy of anyone's machine.
#![allow(dead_code)]

use std::os::unix::fs::symlink;

use crew::pc::Pc;

/// A name that looks like formatting.
pub const ODD: &str = "<img src='/x'> R&D <b>";
const THREADS: usize = 16;

const LOGO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><circle cx="32" cy="32" r="30" fill="#2456b8"/>
<path d="M32 10 L50 46 L14 46 Z" fill="#f4f8ff"/><circle cx="32" cy="36" r="7" fill="#2456b8"/></svg>"##;

fn fill(pc: &Pc, folder: &str, files: &[(&str, &str)]) {
    for (name, text) in files {
        pc.put(&format!("{folder}/{name}"), format!("{text}\n"));
    }
}

fn point(pc: &Pc, path: &str, target: &str) {
    let path = pc.path(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    symlink(pc.path(target), path).unwrap();
}

/// What its programs say.
pub fn answer(cmd: &[&str]) -> Option<(i32, String)> {
    let out = match cmd {
        ["ip", "-j", ..] => r#"[{"ifname": "enp5s0", "addr_info": [{"family": "inet", "local": "192.168.1.50", "prefixlen": 24}]}]"#,
        ["rpm", ..] => return Some((0, "a\n".repeat(2500))),
        ["systemd-detect-virt"] => "none",
        _ => return None,
    };
    Some((0, out.into()))
}

/// Everything is a little further than before, as after two seconds.
pub fn turn(pc: &Pc, n: u64, heat: u64) {
    let line = |name: &str, more: u64| format!("{name} {} 0 {} {} 0 0 0 0 0 0\n", 100 + n * more, 50 + n * 10, 800 + n * 100);
    let threads: String = (0..THREADS).map(|t| line(&format!("cpu{t}"), 10 + 7 * t as u64)).collect();
    pc.put("/proc/stat", line("cpu ", 45) + &threads);
    pc.put("/sys/class/hwmon/hwmon0/temp1_input", format!("{heat}\n"));
    let traffic = [("rx_bytes", (123_456_789 + n * 4_000_000).to_string()), ("tx_bytes", (1000 + n * 90_000).to_string())];
    traffic.iter().for_each(|(name, value)| drop(pc.put(&format!("/sys/class/net/enp5s0/statistics/{name}"), value)));
}

/// What dmidecode says about the memory, and nothing about the drives.
pub const ROOT: [&str; 12] = [
    "@@ dmi",
    "Handle 0x0030, DMI type 17, 92 bytes",
    "Memory Device",
    "\tSize: 16 GB",
    "\tLocator: DIMM 0",
    "\tType: DDR4",
    "\tSpeed: 3600 MT/s",
    "\tManufacturer: Sample",
    "\tSerial Number: SN-RAM-7",
    "\tConfigured Memory Speed: 3600 MT/s",
    "",
    "",
];

pub fn made(pc: &Pc) {
    let thread =
        |n: usize| format!("processor\t: {n}\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 7 5800X 8-Core Processor\nflags\t\t: sse avx2\n\n");
    pc.put("/proc/cpuinfo", (0..THREADS).map(thread).collect::<String>());
    for n in 0..THREADS {
        let place = format!("/sys/devices/system/cpu/cpu{n}");
        let (core, clock) = ((n % 8).to_string(), (3_400_000 + n * 10_000).to_string());
        fill(pc, &place, &[("topology/core_id", &core), ("topology/physical_package_id", "0"), ("cpufreq/scaling_cur_freq", &clock)]);
        fill(pc, &place, &[("cpufreq/cpuinfo_max_freq", "4850000"), ("cpufreq/scaling_governor", "powersave")]);
    }
    let input = "I: Bus=0003 Vendor=046d Product=c08b Version=0111\nN: Name=\"Fast Mouse\"\nH: Handlers=mouse0 event3";
    let memory =
        "MemTotal: 32768000 kB\nMemAvailable: 20000000 kB\nCached: 5000000 kB\nBuffers: 1000 kB\nSwapTotal: 8388608 kB\nSwapFree: 8388608 kB";
    let rest = [
        ("meminfo", memory),
        ("uptime", "93784.2 1"),
        ("cmdline", "root=UUID=aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee ro quiet rd.luks.uuid=luks-aaaaaaaa-1111-2222-3333-ffffffffffff rhgb"),
        ("bus/input/devices", input),
        ("sys/kernel/hostname", "sample-pc"),
        ("sys/kernel/osrelease", "7.1.4-200.fc45.x86_64"),
    ];
    fill(pc, "/proc", &rest);
    let board = [("board_vendor", "Micro-Star International Co., Ltd."), ("board_name", "MAG B550 TOMAHAWK (MS-7C91)"), ("bios_version", "A.F0")];
    fill(pc, "/sys/class/dmi/id", &board);
    fill(pc, "/sys/class/dmi/id", &[("bios_vendor", "American Megatrends"), ("bios_date", "05/20/2025")]);
    let net = "/sys/class/net/enp5s0";
    fill(pc, net, &[("operstate", "up"), ("speed", "2500"), ("duplex", "full"), ("mtu", "1500"), ("address", "aa:bb:cc:dd:ee:ff")]);
    std::fs::create_dir_all(pc.path("/x/card")).unwrap();
    point(pc, &format!("{net}/device"), "/x/card");
    for (n, (name, maker, serial)) in [("Fast Mouse", "Logitech", "SN-MOUSE"), (ODD, "", ""), ("Keyboard", "Sample", "")].into_iter().enumerate() {
        let place = format!("/sys/bus/usb/devices/1-{}", n + 1);
        fill(pc, &place, &[("idVendor", "046d"), ("idProduct", "c08b"), ("product", name), ("speed", "12"), ("version", "2.00"), ("serial", serial)]);
        fill(pc, &place, &[("manufacturer", maker), ("bMaxPower", "300mA"), ("bDeviceClass", "00")]);
    }
    fill(pc, "/sys/bus/usb/devices/usb1", &[("idVendor", "1d6b"), ("idProduct", "0002"), ("product", "Root Hub"), ("bDeviceClass", "09")]);
    let heat = [("name", "k10temp"), ("temp1_label", "Tctl"), ("temp3_input", "48000"), ("temp3_label", "Tccd1"), ("temp1_max", "90000")];
    fill(pc, "/sys/class/hwmon/hwmon0", &heat);
    let chip = [("name", "nct6798"), ("fan1_input", "812"), ("fan2_input", "1104"), ("in0_input", "1312"), ("temp1_input", "34000")];
    fill(pc, "/sys/class/hwmon/hwmon1", &chip);
    fill(pc, "/sys/class/hwmon/hwmon1", &[("temp1_label", "SYSTIN"), ("temp1_max", "80000"), ("temp1_crit", "125000")]);
    pc.put("/etc/os-release", "NAME=Fedora\nPRETTY_NAME=\"Fedora Linux 45\"\nID=fedora\nLOGO=sample-logo\n");
    pc.put("/usr/share/pixmaps/sample-logo.svg", LOGO);
    turn(pc, 0, 52_125);
}
