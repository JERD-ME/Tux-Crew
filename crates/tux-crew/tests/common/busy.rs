// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What runs on the made-up PC and how busy it is, as files of the kernel. Written by hand, not a copy of anyone's machine.
#![allow(dead_code)]

use std::os::unix::fs::symlink;

use crew::pc::Pc;

pub const THREADS: usize = 32;
pub const CARD: &str = "0000:0a:00.0";
const GB: u64 = 1 << 30;

fn fill(pc: &Pc, base: &str, files: &[(&str, &str)]) {
    for (name, text) in files {
        pc.put(&format!("{base}/{name}"), format!("{text}\n"));
    }
}

/// A reading never finds half of what the kernel says.
fn whole(pc: &Pc, path: &str, text: String) {
    let new = pc.put(&format!("{path}.new"), text);
    std::fs::rename(new, pc.path(path)).unwrap();
}

fn point(pc: &Pc, from: &str, to: &str) {
    let (from, to) = (pc.path(from), pc.path(to));
    std::fs::create_dir_all(from.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&to).unwrap();
    symlink(to, from).unwrap();
}

/// A program: number, name, unit, memory in MB, ticks of the processor in each reading, the user's own?
type Program = (i32, &'static str, &'static str, u64, u64, bool);
pub const PROGRAMS: [Program; 15] = [
    (4000, "firefox", "app-org.mozilla.firefox-4100.scope", 410, 190, true),
    (4001, "Isolated Web Co", "app-org.mozilla.firefox-4100.scope", 620, 330, true),
    (4002, "RDD Process", "app-org.mozilla.firefox-4100.scope", 48, 0, true),
    (4003, "gnome-text-edit", "app-org.gnome.TextEditor-4100.scope", 88, 0, true),
    (4004, "bwrap", "app-flatpak-org.example.Notes-4100.scope", 1, 0, true),
    (4005, "notes", "app-flatpak-org.example.Notes-4100.scope", 140, 12, true),
    (4006, "gnome-shell", "org.gnome.Shell@wayland.service", 310, 70, true),
    (4007, "pipewire", "pipewire.service", 14, 20, true),
    (4008, "backup-tool", "app-backup\\x2dtool@autostart.service", 62, 0, true),
    (600, "systemd-journal", "systemd-journald.service", 22, 0, false),
    (601, "NetworkManager", "NetworkManager.service", 12, 6, false),
    (602, "cupsd", "cups.service", 5, 0, false),
    (603, "bluetoothd", "bluetooth.service", 3, 0, false),
    (604, "firewalld", "firewalld.service", 9, 0, false),
    (605, "sshd", "sshd.service", 4, 0, false),
];

/// What doesn't change.
pub fn make(pc: &Pc) {
    for (id, name, exec) in [
        ("org.mozilla.firefox", "Firefox", "firefox"),
        ("org.gnome.TextEditor", "Text Editor", "gnome-text-editor"),
        ("org.example.Notes", "Notes", "flatpak run org.example.Notes"),
    ] {
        pc.put(&format!("/usr/share/applications/{id}.desktop"), format!("[Desktop Entry]\nName={name}\nExec={exec}\nIcon={id}\n"));
    }
    // our own drawings, not those of the real apps
    let apps = "/usr/share/icons/hicolor/scalable/apps";
    for (id, inside) in [
        ("org.mozilla.firefox", r##"<circle cx="8" cy="8" r="7" fill="#e07020"/><circle cx="9" cy="7" r="4" fill="#f8d060"/>"##),
        (
            "org.gnome.TextEditor",
            r##"<rect x="2" y="1" width="12" height="14" rx="2" fill="#f0f0f0"/><path d="M4 5h8M4 8h8M4 11h5" stroke="#3070c0"/>"##,
        ),
    ] {
        pc.put(&format!("{apps}/{id}.svg"), format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">{inside}</svg>"#));
    }
    pc.put("/proc/uptime", "93784.2 1\n");
    pc.put(
        "/proc/cpuinfo",
        (0..THREADS).map(|n| format!("processor\t: {n}\nmodel name\t: AMD Ryzen 9 5900XT 16-Core Processor\n\n")).collect::<String>(),
    );
    for n in 0..THREADS {
        let khz = (3_400_000 + n % 16 * 10_000).to_string();
        fill(pc, &format!("/sys/devices/system/cpu/cpu{n}"), &[("cpufreq/scaling_cur_freq", &khz), ("cpufreq/cpuinfo_max_freq", "5083000")]);
        fill(pc, &format!("/sys/devices/system/cpu/cpu{n}"), &[("topology/core_id", &(n % 16).to_string()), ("topology/physical_package_id", "0")]);
    }
    fill(pc, "/sys/class/hwmon/hwmon1", &[("name", "k10temp"), ("temp1_input", "52000"), ("temp1_label", "Tctl")]);
    let fans = [("fan1_input", "1200"), ("fan1_label", "CPU Fan"), ("fan2_input", "760"), ("fan2_label", "Case Fan 1")];
    fill(pc, "/sys/class/hwmon/hwmon2", &[&[("name", "nct6798")], &fans[..]].concat());
    fill(pc, "/sys/class/powercap/intel-rapl:0", &[("name", "package-0")]);
    fill(pc, "/proc", &[("loadavg", "1.50 1.20 0.90 2/1843 5678"), ("sys/fs/file-nr", "15240\t0\t9223372036854775807")]);
    let memory = "MemTotal: 32768000 kB\nMemFree: 5600000 kB\nMemAvailable: 20000000 kB\nBuffers: 1000 kB\nCached: 14000000 kB\nDirty: 200000 kB\n\
                  SwapTotal: 8388608 kB\nSwapFree: 8088608 kB\nCommitted_AS: 22000000 kB";
    fill(pc, "/proc", &[("meminfo", memory), ("swaps", "Filename Type Size Used Priority\n/dev/zram0 partition 8388608 300000 100")]);
    // a graphics card
    let base = format!("/sys/bus/pci/devices/{CARD}");
    fill(
        pc,
        &base,
        &[("class", "0x030000"), ("vendor", "0x1002"), ("device", "0x73df"), ("power/runtime_status", "active"), ("power/control", "on")],
    );
    point(pc, &format!("{base}/driver"), "/sys/drivers/amdgpu");
    point(pc, "/sys/class/drm/card1/device", &base);
    point(pc, "/sys/class/drm/renderD128/device", &base);
    pc.put("/usr/share/hwdata/pci.ids", "1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t73df  Navi 22 [Radeon RX 6700 XT]\n");
    let size = [3 * GB, 12 * GB].map(|n| n.to_string());
    fill(pc, &base, &[("mem_info_vram_used", &size[0]), ("mem_info_vram_total", &size[1]), ("pp_dpm_sclk", "0: 500Mhz \n1: 2650Mhz *")]);
    let chip = format!("{base}/hwmon/hwmon3");
    fill(
        pc,
        &chip,
        &[("name", "amdgpu"), ("temp1_input", "54000"), ("temp1_label", "edge"), ("power1_average", "88000000"), ("power1_cap", "230000000")],
    );
    fill(pc, &chip, &[("freq1_input", "2100000000"), ("fan1_input", "900"), ("pwm1", "102")]);
    // a disk and the network
    let disk = [("size", "3907029168"), ("removable", "0"), ("queue/rotational", "0"), ("device/model", "WD_BLACK SN850X 2000GB")];
    fill(pc, "/sys/block/nvme0n1", &disk);
    std::fs::create_dir_all(pc.path("/sys/devices/pci/nvme0")).unwrap();
    fill(pc, "/sys/class/net/enp5s0", &[("operstate", "up"), ("speed", "2500"), ("type", "1"), ("carrier", "1"), ("address", "02:00:00:00:00:01")]);
    std::fs::create_dir_all(pc.path("/sys/class/net/enp5s0/device")).unwrap();
    for (pid, name, unit, mb, _, own) in PROGRAMS {
        let uid = if own { pc.uid } else { 0 };
        let status = format!("Name:\t{name}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nVmSwap:\t0 kB");
        let slice = if own { format!("user.slice/user-{uid}.slice/user@{uid}.service/app.slice") } else { "system.slice".into() };
        let files = [("status", status), ("cgroup", format!("0::/{slice}/{unit}")), ("statm", format!("0 {} 0 0 0 0 0", mb * 256))];
        for (file, text) in files {
            pc.put(&format!("/proc/{pid}/{file}"), format!("{text}\n"));
        }
        pc.put(&format!("/proc/{pid}/cmdline"), format!("/usr/bin/{name}\0--sample\0"));
    }
    turn(pc, 0);
}

/// The counters go on. n: which reading.
pub fn turn(pc: &Pc, n: u64) {
    let wave = |every: f64, most: f64| (most * (0.5 + 0.5 * (n as f64 / every).sin())) as u64;
    let line = |name: String, scale: u64, busy: u64| {
        let used: u64 = (0..=n).map(|k| scale * (busy + 5 * (k % 4))).sum();
        format!("{name} {} 0 {} {} 0 0 0 0 0 0\n", used * 3 / 4, used / 4, (n + 1) * scale * 200 - used.min(n * scale * 200))
    };
    let threads: String = (0..THREADS).map(|k| line(format!("cpu{k}"), 1, 10 + (k as u64 * 17) % 60)).collect();
    whole(pc, "/proc/stat", line("cpu ".into(), 32, 40) + &threads + "intr 5\n");
    for (pid, name, _, _, ticks, own) in PROGRAMS {
        whole(
            pc,
            &format!("/proc/{pid}/stat"),
            format!("{pid} ({name}) S 1 {pid} {pid} 0 -1 0 0 0 0 0 {} 0 0 0 20 0 1 0 {}\n", ticks * n, 500 + pid),
        );
        if own {
            let bytes = if pid == 4001 { 2_400_000 * n } else { 0 };
            whole(pc, &format!("/proc/{pid}/io"), format!("read_bytes: {bytes}\nwrite_bytes: 0\n"));
        }
    }
    let used = |gfx: u64, mb: u64| {
        format!(
            "drm-driver:\tamdgpu\ndrm-client-id:\t{mb}\ndrm-pdev:\t{CARD}\ndrm-engine-gfx:\t{} ns\ndrm-memory-vram:\t{} KiB\n",
            gfx * n * 20_000_000,
            mb * 1024
        )
    };
    for (pid, gfx, mb) in [(4000, 1, 210), (4001, 7, 380), (4006, 3, 160)] {
        let place = pc.path(format!("/proc/{pid}/fd"));
        std::fs::create_dir_all(&place).unwrap();
        let _ = symlink("/dev/dri/renderD128", place.join("9")); // it is there already after the first time
        whole(pc, &format!("/proc/{pid}/fdinfo/9"), used(gfx, mb));
    }
    whole(pc, &format!("/sys/bus/pci/devices/{CARD}/gpu_busy_percent"), format!("{}\n", 20 + wave(3.0, 60.0)));
    let (read, written) = (n * 90_000, n * 40_000);
    whole(pc, "/sys/block/nvme0n1/stat", format!("{n} 0 {read} {} {n} 0 {written} 0 0 {} 0\n", n * 5, n * 600));
    whole(pc, "/proc/diskstats", format!("259 0 nvme0n1 {n} 0 {read} {} {n} 0 {written} 0 0 {} 0\n", n * 5, n * 600));
    for (way, bytes) in [("rx", 6_000_000), ("tx", 600_000)] {
        whole(pc, &format!("/sys/class/net/enp5s0/statistics/{way}_bytes"), format!("{}\n", n * bytes));
    }
}
