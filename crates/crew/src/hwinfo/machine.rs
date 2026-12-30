// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages about the system itself, the processor and the motherboard.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::sync::LazyLock;

use regex::Regex;

use super::*;
use crate::boot;
use crate::system::Pm;

// ---------- the system itself -------------------------------------------------

/// When the main disk was made, which is when the system was installed.
fn installed(pc: &Pc) -> Option<String> {
    let made = std::fs::metadata(pc.path("/")).ok()?.created().ok()?;
    let at = made.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    (at >= 1.0).then(|| crate::text::date(at, "%Y-%m-%d"))
}

fn running_for(pc: &Pc) -> Option<String> {
    let up = pc.word("/proc/uptime").split_whitespace().next()?.parse::<f64>().ok()? as u64;
    let days = match up / 86400 {
        0 => String::new(),
        1 => "1 day ".into(),
        n => format!("{n} days "),
    };
    Some(format!("{days}{} h {} min", up % 86400 / 3600, up % 3600 / 60))
}

/// The version of the C library that this app runs with.
fn c_library() -> Option<String> {
    #[cfg(target_env = "gnu")]
    {
        // SAFETY: glibc gives a text that is always there
        let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
        Some(format!("glibc {}", version.to_string_lossy()))
    }
    #[cfg(not(target_env = "gnu"))]
    None
}

fn installed_packages(pc: &Pc, pm: Pm) -> Option<usize> {
    let command: &[&str] = match pm {
        Pm::Dnf | Pm::Zypper => &["rpm", "-qa"],
        Pm::Pacman => &["pacman", "-Qq"],
        Pm::Apt => &["dpkg-query", "-f", "${db:Status-Abbrev}\n", "-W"],
        Pm::None => return None,
    };
    // Debian also lists removed ones whose settings are still there
    let counts = |line: &&str| pm != Pm::Apt || line.as_bytes().get(1) == Some(&b'i');
    Some(pc.run(command).1.lines().filter(counts).count()).filter(|n| *n > 0)
}

pub fn system_pages(pc: &Pc, facts: &Facts) -> Vec<Page> {
    let system = facts.system;
    let last_word = |out: String| out.rsplit(' ').next().unwrap_or_default().to_string();
    let mut page = Page::new("System", &system.name);
    let s = page.section("System");
    s.add("Name", &system.name);
    let release = system::os_release(pc);
    s.add("Version", release.get("VERSION"));
    s.add("Edition", release.get("VARIANT"));
    s.add("Supported until", crate::support::of(pc).map(|support| support.until));
    s.add("Installed", installed(pc));
    s.add("Running for", running_for(pc));
    let virt = pc.run_for(5.0, ["systemd-detect-virt"]).1;
    s.add("Virtual machine", if virt == "none" { "No" } else { &virt });
    s.add_private("Host name", node(pc));
    s.add("Language", ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|name| pc.env(name)));
    s.add("Time zone", crate::text::date(pc.now(), "%Z (UTC%z)"));

    let s = page.section("Kernel");
    s.add("Version", system::kernel(pc));
    let built = pc.word("/proc/sys/kernel/version");
    let asked = || nix::sys::utsname::uname().map(|u| String::from_utf8_lossy(u.version().as_bytes()).into_owned()).unwrap_or_default();
    s.add("Built", if built.is_empty() { asked() } else { built });
    s.add("Start-up options", text(&pc.path("/proc/cmdline")));
    let taint = number(&pc.path("/proc/sys/kernel/tainted"));
    s.add("Outside modules", taint.and_then(|t| if t & (1 | 4096) != 0 { Some("Yes, such as the NVIDIA driver") } else { (t == 0).then_some("No") }));
    s.add("Loaded modules", Some(pc.word("/proc/modules").lines().count()).filter(|n| *n > 0));
    s.add("Clock source", text(&pc.path("/sys/devices/system/clocksource/clocksource0/current_clocksource")));

    let s = page.section("Desktop");
    s.add("Desktop", pc.env("XDG_CURRENT_DESKTOP"));
    if pc.have("plasmashell") {
        s.add("Plasma version", last_word(pc.run_for(10.0, ["plasmashell", "--version"]).1));
    } else if pc.have("gnome-shell") {
        s.add("GNOME version", last_word(pc.run_for(10.0, ["gnome-shell", "--version"]).1));
    }
    s.add(
        "Session",
        pc.env("XDG_SESSION_TYPE").map(|kind| match kind.as_str() {
            "wayland" => "Wayland".into(),
            "x11" => "X11".into(),
            _ => kind,
        }),
    );
    s.add("Shell", pc.env("SHELL"));

    let s = page.section("Software");
    s.add("C library", c_library());
    let systemd = pc.run_for(5.0, ["systemctl", "--version"]).1;
    s.add("systemd", systemd.strip_prefix("systemd ").and_then(|rest| rest.split_whitespace().next()));
    static MESA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Mesa ([0-9.]+)").expect("a good pattern"));
    // the question would wake up a graphics card that is turned off
    if !super::graphics::has_sleeping_card(pc) {
        s.add("Mesa", MESA.captures(&pc.run_for(10.0, ["glxinfo", "-B"]).1).map(|m| m[1].to_string()));
    }
    s.add("Packages", installed_packages(pc, system.pm));
    if pc.have("flatpak") {
        let (code, out) = pc.run_for(20.0, ["flatpak", "list", "--app", "--columns=application"]);
        s.add("Flatpak apps", (code == 0).then(|| out.lines().count()));
    }
    vec![page]
}

// ---------- processor ---------------------------------------------------------

/// Maker, family, model and design. Only well-known desktop and laptop chips; others show just the numbers.
const DESIGNS: [(&str, u32, u32, &str); 18] = [
    ("AuthenticAMD", 23, 1, "Zen (Summit Ridge)"),
    ("AuthenticAMD", 23, 8, "Zen+ (Pinnacle Ridge)"),
    ("AuthenticAMD", 23, 113, "Zen 2 (Matisse)"),
    ("AuthenticAMD", 23, 96, "Zen 2 (Renoir)"),
    ("AuthenticAMD", 25, 33, "Zen 3 (Vermeer)"),
    ("AuthenticAMD", 25, 80, "Zen 3 (Cezanne)"),
    ("AuthenticAMD", 25, 68, "Zen 3+ (Rembrandt)"),
    ("AuthenticAMD", 25, 97, "Zen 4 (Raphael)"),
    ("AuthenticAMD", 25, 116, "Zen 4 (Phoenix)"),
    ("AuthenticAMD", 26, 68, "Zen 5 (Granite Ridge)"),
    ("GenuineIntel", 6, 158, "Kaby Lake or Coffee Lake"),
    ("GenuineIntel", 6, 165, "Comet Lake"),
    ("GenuineIntel", 6, 167, "Rocket Lake"),
    ("GenuineIntel", 6, 151, "Alder Lake"),
    ("GenuineIntel", 6, 154, "Alder Lake (laptop)"),
    ("GenuineIntel", 6, 183, "Raptor Lake"),
    ("GenuineIntel", 6, 186, "Raptor Lake (laptop)"),
    ("GenuineIntel", 6, 198, "Arrow Lake"),
];

type Known = &'static [(&'static str, &'static str)];
const VECTORS: Known = &[
    ("sse", "SSE"),
    ("sse2", "SSE2"),
    ("pni", "SSE3"),
    ("ssse3", "SSSE3"),
    ("sse4_1", "SSE4.1"),
    ("sse4_2", "SSE4.2"),
    ("sse4a", "SSE4a"),
    ("avx", "AVX"),
    ("avx2", "AVX2"),
    ("avx512f", "AVX-512"),
    ("avx_vnni", "AVX-VNNI"),
    ("amx_tile", "AMX"),
    ("fma", "FMA3"),
    ("f16c", "F16C"),
    ("bmi1", "BMI1"),
    ("bmi2", "BMI2"),
    ("popcnt", "POPCNT"),
    ("abm", "ABM"),
];
const ENCRYPTION: Known =
    &[("aes", "AES"), ("vaes", "VAES"), ("pclmulqdq", "PCLMULQDQ"), ("sha_ni", "SHA"), ("rdrand", "RDRAND"), ("rdseed", "RDSEED")];
const VIRTUAL: Known = &[("svm", "AMD-V"), ("vmx", "Intel VT-x"), ("npt", "Nested paging"), ("ept", "Nested paging"), ("avic", "AVIC")];
const PROTECTION: Known = &[
    ("nx", "NX (no execute)"),
    ("smep", "SMEP"),
    ("smap", "SMAP"),
    ("umip", "UMIP"),
    ("user_shstk", "Shadow stack"),
    ("ibt", "Branch tracking"),
    ("sme", "Memory encryption (SME)"),
    ("sev", "SEV"),
];
const CLOCKS: Known = &[
    ("cpb", "Core performance boost"),
    ("ida", "Turbo Boost"),
    ("hwp", "Hardware P-states"),
    ("cppc", "CPPC"),
    ("constant_tsc", "Constant TSC"),
    ("nonstop_tsc", "Nonstop TSC"),
];

// The same for ARM, which has other short names. "sme" is there in both, but means another thing.
const ARM_VECTORS: Known = &[
    ("asimd", "NEON"),
    ("asimdhp", "NEON half precision"),
    ("asimddp", "Dot product"),
    ("i8mm", "Matrix (I8MM)"),
    ("bf16", "BF16"),
    ("sve", "SVE"),
    ("sve2", "SVE2"),
    ("sme", "SME"),
    ("atomics", "Atomics (LSE)"),
    ("crc32", "CRC32"),
];
const ARM_ENCRYPTION: Known = &[
    ("aes", "AES"),
    ("pmull", "PMULL"),
    ("sha1", "SHA-1"),
    ("sha2", "SHA-2"),
    ("sha3", "SHA-3"),
    ("sha512", "SHA-512"),
    ("sm3", "SM3"),
    ("sm4", "SM4"),
    ("rng", "Random numbers"),
];
const ARM_PROTECTION: Known = &[("paca", "Pointer authentication"), ("bti", "Branch tracking"), ("mte", "Memory tagging"), ("ssbs", "SSBS")];

/// 0, 1, 2 and 5 as "0-2, 5"
fn spans(numbers: &[u32]) -> String {
    let mut sorted = numbers.to_vec();
    sorted.sort_unstable();
    let mut out: Vec<(u32, u32)> = vec![];
    for n in sorted {
        match out.last_mut() {
            Some((_, last)) if *last + 1 == n => *last = n,
            _ => out.push((n, n)),
        }
    }
    out.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect::<Vec<_>>().join(", ")
}

fn add_caches(s: &mut Section, threads: &[PathBuf]) {
    let mut seen: BTreeMap<[String; 5], BTreeSet<String>> = BTreeMap::new();
    for cache in threads.iter().flat_map(|thread| folder(&thread.join("cache"))).filter(|i| name_of(i).starts_with("index")) {
        let key = ["level", "type", "size", "ways_of_associativity", "coherency_line_size"].map(|name| text(&cache.join(name)));
        seen.entry(key).or_default().insert(text(&cache.join("shared_cpu_list")));
    }
    for ([level, kind, size, ways, line], shared) in &seen {
        let Some(one) = size.strip_suffix('K').and_then(|n| n.parse::<u64>().ok()).map(|n| n.saturating_mul(1024)) else { continue };
        let what = match kind.as_str() {
            "Data" => " data",
            "Instruction" => " instructions",
            _ => "",
        };
        let many = shared.len() as u64;
        s.add(format!("L{level}{what}"), format!("{many} x {} = {}, {ways}-way, {line}-byte lines", human(one), human(one.saturating_mul(many))));
    }
    if s.rows.is_empty() {
        s.add_always("Caches", "");
    }
}

pub fn cpu_pages(pc: &Pc) -> Vec<Page> {
    let (info, blocks) = cpu_info(pc);
    let get = |name: &str| info.get(name).map(String::as_str);
    let (layout, folders) = (cores(pc), cpu_folders(pc));
    let cpu = pc.path("/sys/devices/system/cpu");
    let says = |name: &str| text(&cpu.join(name));
    let machine = architecture();
    let (maker, model) = if info.contains_key("model name") { Default::default() } else { lscpu(pc) };
    let (maker, model) = (get("vendor_id").unwrap_or(&maker), get("model name").unwrap_or(&model));

    let mut page = Page::new("Processor", if model.is_empty() { &machine } else { model });
    let s = page.section("Processor");
    s.add_always("Name", model);
    s.add(
        "Maker",
        match maker {
            "AuthenticAMD" => "AMD",
            "GenuineIntel" => "Intel",
            _ => maker,
        },
    );
    let of = |name: &str| get(name).and_then(|n| n.parse::<u32>().ok());
    if let (Some(family), Some(model)) = (of("cpu family"), of("model")) {
        s.add("Design", DESIGNS.iter().find(|d| (d.0, d.1, d.2) == (maker, family, model)).map(|d| d.3));
        let stepping = of("stepping");
        let shown = stepping.map_or("?".into(), |n| n.to_string());
        s.add("Family / model / stepping", format!("{family} / {model} / {shown} (hex {family:X} / {model:X} / {:X})", stepping.unwrap_or_default()));
    }
    s.add("Microcode", get("microcode"));
    s.add("Architecture", &machine);
    let sockets: BTreeSet<i64> = layout.keys().map(|(socket, _)| *socket).collect();
    let several = |n: usize| Some(n).filter(|n| *n > 0);
    s.add("Sockets", several(sockets.len()));
    s.add_always("Cores", several(layout.len()));
    let off = folders.iter().filter(|thread| !is_on(thread)).count();
    s.add("Threads", several(folders.len() - off).unwrap_or(blocks));
    s.add("Threads that are turned off", several(off));
    s.add("Address size", get("address sizes"));
    let smt = says("smt/control");
    s.add(
        "Two threads per core (SMT)",
        match smt.as_str() {
            "on" => "On",
            "off" | "forceoff" => "Off",
            "notsupported" | "notimplemented" => "Not supported",
            _ => &smt,
        },
    );

    let s = page.section("Clocks");
    let freq = cpu.join("cpu0/cpufreq");
    s.add("Lowest", mhz(number(&freq.join("cpuinfo_min_freq"))));
    s.add_always("Highest (boost)", mhz(folders.iter().filter_map(|c| number(&c.join("cpufreq/cpuinfo_max_freq"))).max()));
    let nominal = || number(&cpu.join("cpu0/acpi_cppc/nominal_freq")).filter(|n| *n > 0).map(|n| format!("{n} MHz"));
    s.add("Base", mhz(number(&freq.join("base_frequency"))).or_else(nominal));
    let boost = match (says("cpufreq/boost").as_str(), says("intel_pstate/no_turbo").as_str()) {
        ("1", _) | ("", "0") => "On",
        ("0", _) | ("", "1") => "Off",
        _ => "",
    };
    s.add("Boost", boost);
    let status = [says("amd_pstate/status"), says("intel_pstate/status")].into_iter().find(|x| !x.is_empty()).unwrap_or_default();
    s.add("Clock driver", joined([text(&freq.join("scaling_driver")), status], " "));
    s.add("Governor", text(&freq.join("scaling_governor")));
    s.add("Energy preference", text(&freq.join("energy_performance_preference")));
    s.add("Power profile", pc.run_for(5.0, ["powerprofilesctl", "get"]).1);

    add_caches(page.section("Caches"), &folders);

    let s = page.section("Abilities");
    let arm = get("Features");
    let flags: Vec<&str> = get("flags").or(arm).unwrap_or_default().split_whitespace().collect();
    let able = |known: Known| once(known.iter().filter(|(flag, _)| flags.contains(flag)).map(|(_, name)| *name)).join(", ");
    if arm.is_some() {
        s.add("Vector and maths", able(ARM_VECTORS));
        s.add("Encryption", able(ARM_ENCRYPTION));
        s.add("Protection", able(ARM_PROTECTION));
    } else {
        s.add("Vector and maths", able(VECTORS));
        s.add("Encryption", able(ENCRYPTION));
        s.add("Virtual machines", able(VIRTUAL));
        s.add("Protection", able(PROTECTION));
        s.add("Power and clocks", able(CLOCKS));
    }

    let s = page.section("Known processor flaws");
    for f in folder(&cpu.join("vulnerabilities")) {
        s.add(crate::words::capital(&name_of(&f).replace('_', " ")), text(&f));
    }
    let s = page.section("Every flag the processor reports");
    s.add("Flags", flags.join(" "));

    let mut each = Page::new("Processor", "Cores");
    let s = each.section("Core: threads, highest clock");
    let rank = |threads: &[PathBuf]| {
        let first = threads.first()?;
        some_number(&first.join("cpufreq/amd_pstate_prefcore_ranking")).or_else(|| some_number(&first.join("acpi_cppc/highest_perf")))
    };
    let ranks: BTreeMap<_, i64> = layout.iter().filter_map(|(core, threads)| Some((core, rank(threads)?))).collect();
    let order: Vec<i64> = ranks.values().copied().collect::<BTreeSet<_>>().into_iter().rev().collect();
    for (core, threads) in &layout {
        let Some(first) = threads.first() else { continue };
        let numbers: Vec<u32> = threads.iter().filter_map(|t| name_of(t).strip_prefix("cpu")?.parse().ok()).collect();
        let l3 = text(&first.join("cache/index3/shared_cpu_list"));
        let place = ranks.get(core).and_then(|rank| order.iter().position(|r| r == rank)).filter(|_| order.len() > 1);
        let parts = [
            format!("threads {}", spans(&numbers)),
            mhz(number(&first.join("cpufreq/cpuinfo_max_freq"))).unwrap_or_default(),
            if l3.is_empty() { l3 } else { format!("shares L3 with threads {l3}") },
            place.map(|n| format!("quality rank {}", n + 1)).unwrap_or_default(),
        ];
        let socket = if sockets.len() > 1 { format!("Socket {} ", core.0) } else { String::new() };
        s.add(format!("{socket}Core {}", core.1), joined(parts, ", "));
    }
    let more = !s.rows.is_empty();
    let mut pages = vec![page];
    pages.extend(more.then_some(each));
    pages
}

// ---------- board and firmware ------------------------------------------------

static PRIVATE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)serial|uuid|asset tag|service tag").expect("a good pattern"));
static FILLER: LazyLock<Regex> = LazyLock::new(|| {
    let known = r"to be filled by o\.?e\.?m\.?|default string|not specified|none|unknown|system product name|system version|system serial number|";
    let more = r"system manufacturer|not applicable|n/a|0+|x\.x|\W*";
    Regex::new(&format!("(?i)^({known}{more})$")).expect("a good pattern")
});

/// Is this what makers leave in a line that they should have filled in?
pub(super) fn filler(value: &str) -> bool {
    FILLER.is_match(value)
}

/// One part of what dmidecode prints.
pub(super) struct Block {
    pub kind: u32,
    pub title: String,
    pub rows: Vec<(String, String)>,
}

impl Block {
    fn read(lines: &[&str]) -> Option<Block> {
        let [head, title, rest @ ..] = lines else { return None };
        let (handle, kind) = head.strip_prefix("Handle 0x")?.split_once(", DMI type ")?;
        let digits = kind.find(|c: char| !c.is_ascii_digit()).unwrap_or(kind.len());
        if handle.is_empty() || !handle.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut rows: Vec<(String, String)> = vec![];
        for line in rest {
            if let (true, Some((_, value))) = (line.starts_with("\t\t"), rows.last_mut()) {
                *value = joined([value.as_str(), line.trim()], ", ");
            } else if let Some((name, value)) = line.trim().split_once(':') {
                rows.push((name.into(), value.trim().into()));
            }
        }
        Some(Block { kind: kind[..digits].parse().ok()?, title: title.trim().into(), rows })
    }
}

pub(super) fn dmi_blocks(raw: &str) -> Vec<Block> {
    let lines: Vec<&str> = raw.lines().collect();
    lines.split(|line| line.trim().is_empty()).filter_map(Block::read).collect()
}

/// What ARM boards say about themselves. They have no BIOS that could.
const BOARD: &str = "/proc/device-tree";

fn secure_boot(pc: &Pc) -> Option<&'static str> {
    let on = |f: &PathBuf| std::fs::read(f).ok()?.last().map(|b| *b == 1);
    let files = folder(&pc.path("/sys/firmware/efi/efivars"));
    let said = files.iter().filter(|f| name_of(f).starts_with("SecureBoot-")).find_map(on)?;
    Some(if said { "On" } else { "Off" })
}

fn start_up(pc: &Pc, s: &mut Section) {
    let efi = pc.exists("/sys/firmware/efi");
    let size = pc.word("/sys/firmware/efi/fw_platform_size");
    let uefi = format!("UEFI ({}-bit)", if size.is_empty() { "?" } else { &size });
    let without = if pc.exists(BOARD) { word!("The board's own firmware, without UEFI") } else { word!("Legacy BIOS") };
    s.add("Start-up mode", if efi { &uefi } else { without });
    s.add_always("Secure Boot", secure_boot(pc).or((!efi).then_some("Not possible without UEFI")));
}

/// How the PC starts, and with which kernel.
pub fn start_page(pc: &Pc, root: Option<&Root>) -> Page {
    let mut page = Page::new("System", "Start and kernels");
    let s = page.section("Start");
    start_up(pc, s);
    s.add("Boot loader", boot::loader(pc));
    let kernels = boot::kernels(pc);
    if kernels.is_empty() {
        return page;
    }
    let first = root.map(|r| r.kernel.clone()).filter(|version| !version.is_empty()).or_else(|| boot::default_kernel(pc));
    s.add_always("Kernel it starts by default", first.as_deref().or(root.is_none().then_some(PASSWORD)));
    let s = page.section("Installed kernels");
    for k in kernels {
        let about = match (k.running, first.as_ref() == Some(&k.version)) {
            (true, true) => word!("Running now, starts by default"),
            (true, false) => word!("Running now"),
            (false, true) => word!("Starts by default"),
            (false, false) => word!("Installed"),
        };
        s.add(joined([k.name, k.version], " "), about);
    }
    page
}

/// Slots, connectors and more, which only dmidecode knows.
fn dmi_sections(blocks: Vec<Block>) -> Vec<Section> {
    const LABELS: [&str; 5] =
        ["Designation", "Socket Designation", "Internal Reference Designator", "External Reference Designator", "Reference Designation"];
    let mut out = vec![];
    for block in blocks.into_iter().filter(|b| matches!(b.kind, 0..=4 | 7 | 8 | 9 | 11 | 13 | 41)) {
        let label = block.rows.iter().find(|(n, v)| LABELS.contains(&n.as_str()) && !filler(v)).map(|(_, v)| format!(": {v}"));
        let mut s = Section::new(format!("{}{}", block.title.trim_end_matches(" Information"), label.unwrap_or_default()));
        for (name, value) in block.rows.into_iter().filter(|(_, v)| !filler(v)) {
            let private = block.kind == 11 || PRIVATE_NAME.is_match(&name); // 11: whatever the maker wrote
            if private { s.add_private(name, value) } else { s.add(name, value) }
        }
        if !s.rows.is_empty() {
            out.push(s);
        }
    }
    out
}

pub fn board_pages(pc: &Pc, facts: &Facts) -> Vec<Page> {
    let dmi = pc.path("/sys/class/dmi/id");
    let known = |name: &str| Some(text(&dmi.join(name))).filter(|value| !filler(value));
    let board = |name: &str| Some(text(&pc.path(BOARD).join(name))).filter(|value| !filler(value));
    let model = known("board_name").or_else(|| board("model"));
    let title = joined([known("board_vendor"), model.clone()].into_iter().flatten(), " ");
    let mut page = Page::new("Motherboard", if title.is_empty() { "Motherboard" } else { &title });
    let s = page.section("Motherboard");
    s.add_always("Maker", known("board_vendor"));
    s.add_always("Model", model);
    s.add("Revision", known("board_version"));
    s.add_private("Serial number", known("board_serial").or_else(|| board("serial-number")));
    s.add("Bridge chip", joined(facts.pci.iter().filter(|d| d.kind == "0601").map(Pci::full), ", "));
    let s = page.section("PC");
    s.add("Maker", known("sys_vendor"));
    s.add("Model", known("product_name"));
    s.add("Version", known("product_version"));
    s.add("Product family", known("product_family"));
    s.add_private("Serial number", known("product_serial"));
    s.add_private("UUID", known("product_uuid"));
    let s = page.section("BIOS");
    s.add("Maker", known("bios_vendor"));
    s.add_always("Version", known("bios_version"));
    s.add("Date", known("bios_date"));
    s.add("Release", known("bios_release"));
    start_up(pc, s);
    super::kernel::security_chip(pc, &mut page);

    let mut more = Page::new("Motherboard", "Slots, ports and BIOS details");
    match facts.dmi().map(dmi_blocks) {
        Some(blocks) if !blocks.is_empty() => more.sections = dmi_sections(blocks),
        said => {
            let why = if said.is_none() { PASSWORD } else { word!("Install the package \"dmidecode\" to see this") };
            more.section("Details").add("Slots, connectors and more", why);
        }
    }
    vec![page, more]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_in_short() {
        assert_eq!(spans(&[5, 0, 2, 1]), "0-2, 5");
        assert_eq!(spans(&[]), "");
    }

    #[test]
    fn what_makers_forget_to_fill_in() {
        for value in ["To Be Filled By O.E.M.", "Default string", "00000", "", "---", "N/A"] {
            assert!(filler(value), "{value}");
        }
        assert!(!filler("A.F0") && !filler("None of these"));
    }
}
