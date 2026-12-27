// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A made-up desktop PC as files, for tests: Ryzen 9 5900XT, RTX 3060, one SSD, DDR4 with XMP, one fast HDR screen.
//! Written by hand from the kernel's documented formats. It is not a copy of anyone's machine.

use std::os::unix::fs::symlink;

use tempfile::TempDir;

use super::*;
use crate::nvml::{self, Card};
use crate::system::Pm;

pub const THREADS: usize = 32;
pub const GPU: &str = "0000:0a:00.0";
const FLAGS: &str = "fpu sse sse2 ssse3 sse4_1 sse4_2 sse4a avx avx2 fma f16c bmi1 bmi2 popcnt abm aes vaes pclmulqdq sha_ni rdrand rdseed svm npt \
                     avic nx smep smap umip user_shstk cpb cppc constant_tsc nonstop_tsc pni";

const PCI_IDS: &str = "# made-up extract
1022  Advanced Micro Devices, Inc. [AMD]
\t790e  FCH LPC Bridge
\t1480  Starship/Matisse Root Complex
10de  NVIDIA Corporation
\t2503  GA106 [GeForce RTX 3060]
\t\t1462 5136  Sample Edition
15b7  Sandisk Corp
\t5030  WD Black SN850X NVMe SSD
8086  Intel Corporation
\t15f3  Ethernet Controller I225-V
1462  Micro-Star International Co., Ltd. [MSI]
C 01  Mass storage controller
\t08  Non-Volatile memory controller
C 02  Network controller
\t00  Ethernet controller
C 03  Display controller
\t00  VGA compatible controller
C 06  Bridge
\t00  Host bridge
\t01  ISA bridge
";

const NVIDIA_XML: &str = r#"<?xml version="1.0" ?>
<!DOCTYPE nvidia_smi_log SYSTEM "nvsmi_device_v12.dtd">
<nvidia_smi_log><timestamp>x</timestamp><driver_version>575.64.05</driver_version><cuda_version>13.1</cuda_version><attached_gpus>1</attached_gpus>
<gpu id="00000000:0A:00.0"><product_name>NVIDIA GeForce RTX 3060</product_name><product_architecture>Ampere</product_architecture>
<serial>N/A</serial><uuid>GPU-11111111-2222-3333-4444-555555555555</uuid><vbios_version>94.06.2F.00.9A</vbios_version>
<pci><pci_gpu_link_info><pcie_gen><max_link_gen>4</max_link_gen><current_link_gen>1</current_link_gen></pcie_gen></pci_gpu_link_info></pci>
<fan_speed>30 %</fan_speed><fb_memory_usage><total>12288 MiB</total><used>1500 MiB</used></fb_memory_usage>
<gpu_power_readings><current_power_limit>285.00 W</current_power_limit><module_power>N/A</module_power></gpu_power_readings>
<performance_state>P8</performance_state><clocks_event_reasons><clocks_event_reason_gpu_idle>Active</clocks_event_reason_gpu_idle>
<clocks_event_reason_sw_power_cap>Not Active</clocks_event_reason_sw_power_cap></clocks_event_reasons>
<supported_clocks><supported_mem_clock><value>7501 MHz</value><supported_graphics_clock>2130 MHz</supported_graphics_clock>
<supported_graphics_clock>2115 MHz</supported_graphics_clock><supported_graphics_clock>210 MHz</supported_graphics_clock></supported_mem_clock>
<supported_mem_clock><value>405 MHz</value><supported_graphics_clock>420 MHz</supported_graphics_clock></supported_mem_clock></supported_clocks>
<processes><process_info><pid>4242</pid><type>G</type><process_name>/usr/bin/secret-app --token=abc --type=gpu-process</process_name>
<used_memory>512 MiB</used_memory></process_info><process_info><pid>77</pid><type>C+G</type><process_name>/opt/My render/render</process_name>
<used_memory>N/A</used_memory></process_info></processes><accounted_processes></accounted_processes></gpu></nvidia_smi_log>"#;

const UDEV: &str = "P: /devices/virtual/dmi/id
E: MEMORY_ARRAY_NUM_DEVICES=2
E: MEMORY_ARRAY_MAX_CAPACITY=137438953472
E: MEMORY_DEVICE_0_PRESENT=0
E: MEMORY_DEVICE_0_LOCATOR=DIMM_A1
E: MEMORY_DEVICE_1_LOCATOR=DIMM_A2
E: MEMORY_DEVICE_1_SIZE=17179869184
E: MEMORY_DEVICE_1_TYPE=DDR4
E: MEMORY_DEVICE_1_SPEED_MTS=3600
E: MEMORY_DEVICE_1_CONFIGURED_SPEED_MTS=3600
E: MEMORY_DEVICE_1_SERIAL_NUMBER=SN-RAM-1
E: MEMORY_DEVICE_1_CONFIGURED_VOLTAGE=1.35";

const SMART: &str = r#"{"smart_status": {"passed": true}, "nvme_version": {"string": "2.0"}, "temperature": {"current": 44},
"power_on_time": {"hours": 4800}, "power_cycle_count": 410, "serial_number": "SN-NVME",
"nvme_smart_health_information_log": {"percentage_used": 2, "available_spare": 100, "available_spare_threshold": 10, "data_units_written": 60000000,
"data_units_read": 1, "media_errors": 0, "unsafe_shutdowns": 12, "critical_warning": 0}}"#;

const KSCREEN: &str = "\x1b[01;32mOutput: \x1b[0;0m1 DP-1 aaaa
\tenabled
\tModes:  1:2560x1440@165!*  2:2560x1440@60
\tScale: 1
\tVrr: Automatic
\tHDR: enabled
\t\tSDR brightness: 203 nits
\tWide Color Gamut: enabled";

pub const LSBLK: &str = r#"{"blockdevices": [{"name": "nvme0n1", "type": "disk", "size": 2000398934016, "children": [
{"name": "nvme0n1p1", "type": "part", "size": 1073741824, "fstype": "vfat", "fsver": "FAT32", "mountpoint": "/boot/efi", "uuid": "AAAA-BBBB",
 "fsused": "20000000"},
{"name": "nvme0n1p3", "type": "part", "size": 1999000000000, "fstype": "btrfs", "label": "fedora", "mountpoint": "/", "fsused": 700000000000,
 "uuid": "aaaaaaaa-1111-2222-3333-eeeeeeeeeeee"}]}]}"#;

const ADDRESSES: &str = r#"[{"ifname": "enp5s0", "addr_info": [{"family": "inet", "local": "192.168.1.50", "prefixlen": 24}]}]"#;

/// What the programs of this PC say. None: there is no such program, or it says nothing.
pub fn answer(cmd: &[&str]) -> Option<(i32, String)> {
    let out = match cmd {
        ["have", _] => "",
        ["udevadm", ..] => UDEV,
        ["nvidia-smi", "-q", "-x"] => NVIDIA_XML,
        ["kscreen-doctor", "-o"] => KSCREEN,
        ["lsblk", ..] => LSBLK,
        ["ip", "-j", ..] => ADDRESSES,
        ["ip", "route", ..] => "default via 192.168.1.1 dev enp5s0 proto dhcp",
        ["systemd-detect-virt"] => "none",
        ["rpm", ..] => return Some((0, "a\n".repeat(2500))),
        ["plasmashell", ..] => "plasmashell 6.7.1",
        _ => return None,
    };
    Some((0, out.into()))
}

/// What dmidecode prints on this PC.
fn dmi() -> String {
    let mut out = String::from(
        "# dmidecode 3.6\nSMBIOS 3.3.0 present.\n\nHandle 0x0000, DMI type 0, 26 bytes\nBIOS Information\n\t\
         Vendor: American Megatrends International, LLC.\n\
         \tVersion: A.F0\n\tCharacteristics:\n\t\tPCI is supported\n\t\tUEFI is supported\n\nHandle 0x0010, DMI type 9, 17 bytes\nSystem Slot \
         Information\n\tDesignation: PCIEX16\n\tType: x16 PCI Express 4 x16\n\tCurrent Usage: In Use\n\nHandle 0x0020, DMI type 16, 23 bytes\n\
         Physical Memory Array\n\tMaximum Capacity: 128 GB\n\tError Correction Type: None\n\n",
    );
    for n in 0..4 {
        let size = if n % 2 == 1 { "16 GB" } else { "No Module Installed" };
        let channel = if n / 2 == 0 { 'A' } else { 'B' };
        out += &format!(
            "Handle 0x003{n}, DMI type 17, 92 bytes\nMemory Device\n\tSize: {size}\n\tLocator: DIMM {}\n\tBank Locator: P0 CHANNEL {channel}\n\t\
             Type: DDR4\n\tSpeed: 3600 MT/s\n\tManufacturer: G.Skill\n\tSerial Number: SN-RAM-{n}\n\tPart Number: F4-3600C18-16GTZN\n\tRank: 2\n\t\
             Configured Memory Speed: 3600 MT/s\n\tConfigured Voltage: 1.35 V\n\n",
            n % 2
        );
    }
    out
}

/// What the admin helper says about this PC.
pub fn root_lines() -> Vec<String> {
    let dmi = dmi();
    ["@@ dmi"].into_iter().chain(dmi.lines()).chain(["@@ smart nvme0n1"]).chain(SMART.lines()).map(String::from).collect()
}

pub fn edid() -> Vec<u8> {
    fn done(mut block: Vec<u8>) -> Vec<u8> {
        block.resize(127, 0);
        let sum = block.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
        block.push(sum.wrapping_neg());
        block
    }
    let words = |kind: u8, value: &str| {
        let mut block = vec![0, 0, 0, kind, 0];
        block.extend(format!("{value}\n").bytes());
        block.resize(18, b' ');
        block
    };
    let mut base = vec![0, 255, 255, 255, 255, 255, 255, 0];
    base.extend([0x1E, 0x6D, 0x34, 0x12, 0x15, 0xCD, 0x5B, 0x07, 10, 34, 1, 4, 0xB5, 60, 34, 120, 0x3A]);
    base.resize(54, 0);
    // 2560 x 1440 at 60 Hz: 241.5 MHz, with 160 and 41 between the pictures
    let ([c0, c1], [w0, w1], [h0, h1]) = (24150u16.to_le_bytes(), 2560u16.to_le_bytes(), 1440u16.to_le_bytes());
    base.extend([c0, c1, w0, 160, w1 << 4, h0, 41, h1 << 4]);
    base.resize(72, 0);
    base.extend(words(0xFC, "FAST-27"));
    base.extend(words(0xFF, "SN-SCREEN"));
    base.extend([0, 0, 0, 0xFD, 0, 48, 165, 30, 255, 60]);
    base.resize(126, 0);
    base.push(2);
    let mut tv = vec![2, 3, 4 + 7 + 4 + 9, 0];
    tv.extend([0xE6, 6, 0x05, 1, 96, 70, 20]);
    tv.extend([0xE3, 5, 0xE0, 0]);
    tv.extend([0x68, 0x1A, 0, 0, 1, 1, 48, 165, 0]);
    let mut fast = vec![0x70, 0x20, 30, 0, 0, 0x22, 0, 20];
    fast.extend(&(704_365u32 - 1).to_le_bytes()[..3]); // 2640 x 1617 x 165 = 704.4 MHz
    fast.push(0);
    fast.extend([2560u16, 80, 8, 32, 1440, 177, 8, 6].iter().flat_map(|v| (v - 1).to_le_bytes()));
    [done(base), done(tv), done(fast)].concat()
}

pub fn spd() -> Vec<u8> {
    let mut b = vec![0u8; 512];
    (b[2], b[12], b[13]) = (0x0C, 0b001001, 0b011);
    // 0.75 ns, 13.75 ns, tRAS 32 ns, tRC 45.75 ns
    (b[18], b[24], b[25], b[26], b[27], b[28], b[29]) = (6, 110, 110, 110, 0x11, 0, 110);
    b[320..325].copy_from_slice(&[0x04, 0xCD, 0, 0x22, 0x15]);
    b[329..349].copy_from_slice(b"F4-3600C18-16GTZN   ");
    b[350..352].copy_from_slice(&[0x80, 0xce]);
    b[384..387].copy_from_slice(&[0x0c, 0x4a, 1]);
    let x = &mut b[393..440];
    (x[0], x[3], x[38]) = (0x80 | 35, 5, 187); // 1.35 V, 0.556 ns
    (x[8], x[9], x[10]) = (80, 98, 98); // 18, 22, 22 ticks
    (x[11], x[12], x[13]) = (0x10, 186, 4);
    (x[35], x[36]) = (238, 238);
    b
}

pub fn screens() -> Vec<Screen> {
    vec![Screen { name: "DP-1".into(), width: 2560, height: 1440, hz: 164.96, scale: 1.0, main: Some(true), ..Screen::default() }]
}

pub fn system() -> System {
    System { name: "Fedora Linux 45".into(), pm: Pm::Dnf, desktop: "KDE".into(), root_fs: "btrfs".into(), has_nvidia: true, ..System::default() }
}

/// What NVIDIA's driver says about the card.
pub fn cards() -> Vec<Card> {
    vec![Card {
        name: "NVIDIA GeForce RTX 3060".into(),
        address: GPU.into(),
        driver: "575.64.05".into(),
        busy: Some(3),
        encode: Some(0),
        decode: Some(0),
        used: Some(1500 << 20),
        total: Some(12288 << 20),
        heat: Some(41),
        power: Some(35.12),
        power_limit: Some(285.0),
        clock: Some(210),
        clock_most: Some(2100),
        memory_clock: Some(405),
        memory_clock_most: Some(7501),
        fans: vec![(30, Some(1100))],
        programs: BTreeMap::from([(4001, (2, 300 << 20))]),
        ..Card::default()
    }]
}

/// The PC, as long as the test needs it.
pub struct Made {
    pub pc: Pc,
    _folder: TempDir,
}

impl Drop for Made {
    fn drop(&mut self) {
        nvml::MADE_UP.set(None);
    }
}

impl Made {
    pub fn put(&self, path: &str, text: impl AsRef<[u8]>) -> PathBuf {
        self.pc.put(path, text)
    }

    /// Several files in one folder.
    pub fn fill(&self, folder: &str, files: &[(&str, &str)]) {
        for (name, text) in files {
            self.put(&format!("{folder}/{name}"), format!("{text}\n"));
        }
    }

    /// A link, whose folder is made when it isn't there. Both are places on this PC.
    pub fn point(&self, path: &str, target: &str) {
        let path = self.pc.path(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(self.pc.path(target), path).unwrap();
    }

    /// Now with these cards of NVIDIA.
    pub fn with_cards(&self, cards: Vec<Card>) {
        nvml::MADE_UP.set(Some(cards));
    }

    fn pci(&self, address: &str, kind: &str, vendor: &str, device: &str, driver: &str) -> String {
        let place = format!("/sys/bus/pci/devices/{address}");
        let (class, vendor, device) = (format!("0x{kind}00"), format!("0x{vendor}"), format!("0x{device}"));
        self.fill(&place, &[("class", &class), ("vendor", &vendor), ("device", &device), ("revision", "0xa1")]);
        let on_card = if kind == "0300" { ["0x1462", "0x5136"] } else { ["0x0000", "0x0000"] };
        self.fill(&place, &[("subsystem_vendor", on_card[0]), ("subsystem_device", on_card[1])]);
        if !driver.is_empty() {
            self.point(&format!("{place}/driver"), &format!("/x/drivers/{driver}"));
        }
        place
    }

    fn pcie(&self, place: &str, now: (&str, &str), most: (&str, &str)) {
        for (which, (speed, width)) in [("current", now), ("max", most)] {
            self.put(&format!("{place}/{which}_link_speed"), format!("{speed} GT/s PCIe\n"));
            self.put(&format!("{place}/{which}_link_width"), width);
        }
    }

    fn processor(&self) {
        let thread = |n: usize| {
            format!(
                "processor\t: {n}\nvendor_id\t: AuthenticAMD\ncpu family\t: 25\nmodel\t\t: 33\nmodel name\t: AMD Ryzen 9 5900XT 16-Core Processor\n\
                 stepping\t: 2\nmicrocode\t: 0xa20120e\nflags\t\t: {FLAGS}\naddress sizes\t: 48 bits physical, 48 bits virtual\n\n"
            )
        };
        self.put("/proc/cpuinfo", (0..THREADS).map(thread).collect::<String>());
        let stat: String = (0..THREADS).map(|n| format!("cpu{n} 10 0 10 80 0 0 0 0 0 0\n")).collect();
        self.put("/proc/stat", format!("cpu  100 0 100 800 0 0 0 0 0 0\n{stat}"));
        for n in 0..THREADS {
            let (place, core) = (format!("/sys/devices/system/cpu/cpu{n}"), n % 16);
            self.fill(&place, &[("topology/core_id", &core.to_string()), ("topology/physical_package_id", "0"), ("acpi_cppc/nominal_freq", "3400")]);
            let (now, rank) = ((3_400_000 + core * 10_000).to_string(), (236 - core * 5).to_string());
            let clocks = [("cpuinfo_min_freq", "550000"), ("cpuinfo_max_freq", "5083000"), ("scaling_cur_freq", &now)];
            self.fill(&format!("{place}/cpufreq"), &clocks);
            let more = [("scaling_driver", "amd-pstate-epp"), ("scaling_governor", "powersave"), ("amd_pstate_prefcore_ranking", &rank)];
            self.fill(&format!("{place}/cpufreq"), &more);
            let first = core / 8 * 8;
            let (own, l3) = (format!("{core},{}", core + 16), format!("{first}-{},{}-{}", first + 7, first + 16, first + 23));
            let caches = [
                ("1", "Data", "32K", "8", &own),
                ("1", "Instruction", "32K", "8", &own),
                ("2", "Unified", "512K", "8", &own),
                ("3", "Unified", "32768K", "16", &l3),
            ];
            for (i, (level, kind, size, ways, shared)) in caches.into_iter().enumerate() {
                let files = [("level", level), ("type", kind), ("size", size), ("ways_of_associativity", ways), ("coherency_line_size", "64")];
                self.fill(&format!("{place}/cache/index{i}"), &files);
                self.put(&format!("{place}/cache/index{i}/shared_cpu_list"), shared);
            }
        }
        let rest = [("smt/control", "on"), ("cpufreq/boost", "1"), ("amd_pstate/status", "active"), ("vulnerabilities/meltdown", "Not affected")];
        self.fill("/sys/devices/system/cpu", &rest);
    }

    fn graphics(&self) {
        let gpu = self.pci(GPU, "0300", "10de", "2503", "nvidia");
        self.pcie(&gpu, ("2.5", "16"), ("16.0", "16"));
        self.put(&format!("{gpu}/resource"), "0x00000000fb000000 0x00000000fbffffff 0x0\n0x0000007c00000000 0x0000007fffffffff 0x0\n");
        self.put("/sys/module/nvidia/version", "575.64.05\n");
        self.point("/sys/class/drm/card1/device", &gpu);
        for (plug, there) in [("DP-1", true), ("HDMI-A-1", false)] {
            let place = format!("/sys/class/drm/card1-{plug}");
            let state = if there { ("connected", "enabled", "2560x1440\n2560x1440\n1920x1080") } else { ("disconnected", "disabled", "") };
            self.fill(&place, &[("status", state.0), ("enabled", state.1), ("modes", state.2)]);
            self.put(&format!("{place}/edid"), if there { edid() } else { vec![] });
        }
    }

    fn drive(&self) {
        let nvme = self.pci("0000:01:00.0", "0108", "15b7", "5030", "nvme");
        self.pcie(&nvme, ("16.0", "4"), ("16.0", "4"));
        self.fill("/sys/class/nvme/nvme0", &[("model", "WD_BLACK SN850X 2000GB"), ("serial", "SN-NVME"), ("firmware_rev", "620361WD")]);
        self.point("/sys/class/nvme/nvme0/device", &nvme);
        self.fill("/sys/block/nvme0n1", &[("size", "3907029168"), ("removable", "0"), ("stat", "100 0 2000000 0 100 0 4000000 0 0 0 0")]);
        let queue = [("rotational", "0"), ("logical_block_size", "512"), ("physical_block_size", "512"), ("scheduler", "[none] mq-deadline")];
        self.fill("/sys/block/nvme0n1/queue", &queue);
        self.fill("/sys/block/nvme0n1/queue", &[("discard_max_bytes", "2199023255040"), ("write_cache", "write back")]);
        self.point("/sys/block/nvme0n1/device", "/sys/class/nvme/nvme0");
        let heat = [("name", "nvme"), ("temp1_input", "43850"), ("temp1_label", "Composite"), ("temp1_max", "81850"), ("temp1_crit", "84850")];
        self.fill("/sys/class/hwmon/hwmon1", &heat);
        self.point("/sys/class/hwmon/hwmon1/device", "/sys/class/nvme/nvme0");
    }

    fn network(&self) {
        let card = self.pci("0000:05:00.0", "0200", "8086", "15f3", "igc");
        self.pcie(&card, ("5.0", "1"), ("5.0", "1"));
        let place = "/sys/class/net/enp5s0";
        self.fill(place, &[("operstate", "up"), ("speed", "2500"), ("duplex", "full"), ("mtu", "1500"), ("address", "aa:bb:cc:dd:ee:ff")]);
        self.fill(&format!("{place}/statistics"), &[("rx_bytes", "123456789"), ("tx_bytes", "1000"), ("rx_errors", "0"), ("tx_errors", "0")]);
        self.point(&format!("{place}/device"), &card);
    }

    fn rest(&self) {
        let memory =
            "MemTotal: 32768000 kB\nMemAvailable: 20000000 kB\nCached: 5000000 kB\nBuffers: 1000 kB\nSwapTotal: 8388608 kB\nSwapFree: 8388608 kB";
        let input = "I: Bus=0003 Vendor=046d Product=c08b Version=0111\nN: Name=\"Fast Mouse\"\nH: Handlers=mouse0 event3";
        let sound = " 0 [NVidia         ]: HDA-Intel - HDA NVidia\n                      HDA NVidia at 0xfc080000 irq 100";
        self.fill(
            "/proc",
            &[
                ("meminfo", memory),
                ("swaps", "Filename Type Size Used Priority\n/dev/zram0 partition 8388604 0 100"),
                ("uptime", "93784.2 1"),
                ("cmdline", "root=UUID=aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee ro quiet"),
                ("asound/cards", sound),
                ("asound/card0/codec#0", "Codec: Nvidia GPU a5 HDMI/DP"),
                ("bus/input/devices", input),
                ("sys/kernel/hostname", "sample-pc"),
                ("sys/kernel/osrelease", "7.1.4-200.fc45.x86_64"),
            ],
        );
        let board = [("board_vendor", "Micro-Star International Co., Ltd."), ("board_name", "MAG B550 TOMAHAWK (MS-7C91)")];
        self.fill("/sys/class/dmi/id", &board);
        let bios = [("bios_vendor", "American Megatrends"), ("bios_version", "A.F0"), ("bios_date", "05/20/2025")];
        self.fill("/sys/class/dmi/id", &bios);
        self.fill("/sys/class/dmi/id", &[("board_version", "Default string"), ("product_name", "To Be Filled By O.E.M.")]);
        self.put("/sys/firmware/efi/fw_platform_size", "64\n");
        self.put("/sys/firmware/efi/efivars/SecureBoot-8be4df61", [6, 0, 0, 0, 0]);
        self.put("/sys/class/tpm/tpm0/tpm_version_major", "2\n");
        self.put("/etc/crypttab", "root UUID=1 none tpm2-device=auto\n");
        self.pci("0000:00:00.0", "0600", "1022", "1480", "");
        self.pci("0000:00:14.3", "0601", "1022", "790e", "");
        let mouse = [("idVendor", "046d"), ("idProduct", "c08b"), ("product", "Fast Mouse"), ("manufacturer", "Logitech"), ("speed", "12")];
        self.fill("/sys/bus/usb/devices/1-4", &mouse);
        let more = [("version", "2.00"), ("bMaxPower", "300mA"), ("serial", "SN-MOUSE"), ("bDeviceClass", "00"), ("1-4:1.0/bInterfaceClass", "03")];
        self.fill("/sys/bus/usb/devices/1-4", &more);
        let heat = [("name", "k10temp"), ("temp1_input", "52125"), ("temp1_label", "Tctl"), ("temp3_input", "48000"), ("temp3_label", "Tccd1")];
        self.fill("/sys/class/hwmon/hwmon0", &heat);
        self.put("/sys/bus/i2c/drivers/ee1004/1-0051/eeprom", spd());
        self.put("/usr/share/hwdata/pci.ids", PCI_IDS);
        self.put("/usr/share/hwdata/usb.ids", "");
        self.put("/etc/os-release", "ID=fedora\nPRETTY_NAME=\"Fedora Linux 45\"\n");
    }
}

thread_local! {
    static ASKED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(vec![]) };
}

/// Remembers that somebody read this file.
pub fn note(path: &Path) {
    ASKED.with_borrow_mut(|asked| asked.push(path.into()));
}

/// The files that this test read since it asked the last time.
pub fn asked() -> Vec<PathBuf> {
    ASKED.take()
}

/// A PC with these programs, but without any files.
pub fn bare() -> Made {
    let folder = tempfile::tempdir().unwrap();
    Made { pc: Pc::pretend(folder.path()).answers(answer), _folder: folder }
}

/// The whole PC, with its programs and its graphics card.
pub fn made() -> Made {
    let made = bare();
    made.processor();
    made.graphics();
    made.drive();
    made.network();
    made.rest();
    made.with_cards(cards());
    made
}
