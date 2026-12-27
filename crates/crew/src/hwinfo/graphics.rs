// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages about graphics cards, and about what draws with them.

use std::sync::LazyLock;

use regex::Regex;

use super::*;
use crate::nvml;

/// A part of a text in XML.
#[derive(Debug, Default, PartialEq)]
struct Node {
    tag: String,
    /// The value of its attribute "id".
    id: String,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, tag: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.tag == tag)
    }
}

fn plain(text: &str) -> String {
    let marks = [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")];
    marks.iter().fold(text.trim().to_string(), |text, (mark, letter)| text.replace(mark, letter))
}

/// Reads as much of XML as nvidia-smi writes: elements, their attributes and texts. None when something isn't closed.
fn xml(raw: &str) -> Option<Node> {
    let mut open = vec![Node::default()];
    let mut rest = raw;
    while let Some((before, more)) = rest.split_once('<') {
        open.last_mut()?.text.push_str(before);
        let (tag, after) = match more.strip_prefix("!--") {
            Some(comment) => ("!", comment.split_once("-->")?.1),
            None => more.split_once('>')?,
        };
        rest = after;
        if tag.starts_with(['?', '!']) {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            let mut done = open.pop().filter(|node| node.tag == name.trim())?;
            done.text = plain(&done.text);
            open.last_mut()?.children.push(done);
            continue;
        }
        let (inside, closed) = tag.strip_suffix('/').map_or((tag, false), |inside| (inside, true));
        let (name, more) = inside.split_once(char::is_whitespace).unwrap_or((inside, ""));
        let id = more.split_once("id=\"").and_then(|(_, id)| id.split_once('"')).map(|(id, _)| plain(id)).unwrap_or_default();
        let node = Node { tag: name.into(), id, ..Node::default() };
        if closed { open.last_mut()?.children.push(node) } else { open.push(node) }
    }
    let whole = open.pop().filter(|_| open.is_empty())?;
    whole.children.into_iter().next()
}

/// The name of a line in the report of nvidia-smi: "fb_memory_usage" as "Video memory usage"
fn words(tag: &str) -> String {
    let word = |w: &str| {
        String::from(match w {
            "gpu" => "GPU",
            "gpus" => "GPUs",
            "vram" => "VRAM",
            "sw" => "software",
            "hw" => "hardware",
            "pci" => "PCI",
            "vbios" => "VBIOS",
            "fb" => "Video",
            "cuda" => "CUDA",
            "ecc" => "ECC",
            "uuid" => "UUID",
            "sm" => "Shader",
            "mem" => "memory",
            "pcie" => "PCIe",
            "bar1" => "BAR1",
            "temp" => "temperature",
            "gsp" => "GSP",
            "id" => "ID",
            "util" => "load",
            "tx" => "Send",
            "rx" => "Receive",
            "max" => "highest",
            "min" => "lowest",
            "gen" => "generation",
            "jpeg" => "JPEG",
            "ofa" => "OFA",
            other => other,
        })
    };
    let all = joined(tag.to_lowercase().split('_').map(word), " ");
    let mut letters = all.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// Did the driver fill in this line?
fn usable(value: &str) -> bool {
    let bare = value.strip_prefix('[').unwrap_or(value);
    let none = ["", "N/A", "None", "Requested functionality has been deprecated", "Not Supported", "Unknown Error"];
    !none.contains(&bare.strip_suffix(']').unwrap_or(bare))
}

/// The programs that use the card, by their numbers.
fn on_card(all: &Node) -> Section {
    let mut s = Section { passing: true, ..Section::new(words(&all.tag)) };
    for program in &all.children {
        let get = |tag: &str| program.child(tag).map_or("", |v| v.text.as_str());
        // what was typed behind the name can be a secret
        let name = get("process_name").split(" --").next().unwrap_or_default();
        let kind = match get("type") {
            "G" => "graphics",
            "C" => "compute",
            "C+G" => "compute and graphics",
            other => other,
        };
        let memory = Some(get("used_memory")).filter(|v| usable(v)).unwrap_or_default();
        s.add(format!("PID {}", get("pid")), joined([name, kind, memory], ", "));
    }
    if all.children.is_empty() && all.text.is_empty() {
        s.add("Running now", "None");
    }
    s
}

/// The clocks that the card can be told to keep: some for its memory, and a long list for each of them.
fn clock_steps(all: &Node) -> Section {
    let mut s = Section::new(words(&all.tag));
    for memory in &all.children {
        let steps: Vec<&str> = memory.children.iter().filter(|c| c.tag == "supported_graphics_clock").map(|c| c.text.as_str()).collect();
        let range = match steps[..] {
            [] => String::new(),
            [only] => format!("Graphics {only}"),
            [most, .., least] => format!("Graphics {least} to {most}, {} steps", steps.len()),
        };
        s.add(format!("Memory at {}", memory.child("value").map_or("?", |v| &v.text)), range);
    }
    s
}

/// Whatever nvidia-smi says about one card, without the lines it can't fill in.
fn nvidia_sections(card: &Node) -> Vec<Section> {
    fn walk(node: &Node, at: usize, out: &mut Vec<Section>) {
        for child in &node.children {
            let name = words(&child.tag);
            match child.tag.as_str() {
                "processes" => out.push(on_card(child)),
                "supported_clocks" => out.push(clock_steps(child)),
                "accounted_processes" => {} // programs that ended long ago, on servers that keep count
                _ if !child.children.is_empty() => {
                    out.push(Section::new(name));
                    walk(child, out.len() - 1, out);
                }
                tag if usable(&child.text) => {
                    let private = ["serial", "uuid", "guid"].iter().any(|word| tag.contains(word)) || tag.ends_with("pdi");
                    if private { out[at].add_private(name, &child.text) } else { out[at].add(name, &child.text) }
                }
                _ => {}
            }
        }
    }
    let mut out = vec![Section::new("NVIDIA driver report")];
    walk(card, 0, &mut out);
    out.retain(|s| !s.rows.is_empty());
    out
}

/// A card can turn itself off while nothing uses it. Most questions wake it up.
pub fn is_asleep(card: &Path) -> bool {
    text(&card.join("power/runtime_status")) == "suspended"
}

pub fn has_sleeping_card(pc: &Pc) -> bool {
    folder(&pc.path("/sys/bus/pci/devices")).iter().any(|d| text(&d.join("class")).starts_with("0x03") && is_asleep(d))
}

fn nvidia_report(pc: &Pc) -> Option<Node> {
    let ask = |more: &[&str]| {
        let (code, out) = pc.run_for(20.0, [&["nvidia-smi", "-q", "-x"], more].concat());
        xml(&out).filter(|_| code == 0)
    };
    let awake = nvml::awake(pc);
    if awake.is_empty() {
        return None;
    }
    if awake.len() == nvml::cards(pc).len() {
        return ask(&[]);
    }
    // the ones that are off stay off
    let mut reports = awake.iter().filter_map(|card| ask(&["-i", &name_of(card)]));
    let mut all = reports.next()?;
    all.children.extend(reports.flat_map(|more| more.children).filter(|part| part.tag == "gpu"));
    Some(all)
}

/// The end of a PCI address: nvidia-smi writes the first number with more digits.
fn same_place(one: &str, other: &str) -> bool {
    let end = |address: &str| address.get(address.len().saturating_sub(10)..).map(str::to_lowercase);
    end(one).is_some_and(|e| end(other) == Some(e))
}

/// The biggest part of the card's memory that the processor can reach at once.
fn largest_window(card: &Path) -> Option<u64> {
    let hex = |n: &str| u64::from_str_radix(n.trim_start_matches("0x"), 16).ok();
    let size = |line: &str| {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [from, to, _] = parts[..] else { return None };
        let (from, to) = (hex(from)?, hex(to).filter(|to| *to > 0)?);
        to.checked_sub(from)?.checked_add(1)
    };
    text(&card.join("resource")).lines().take(6).filter_map(size).max()
}

/// The clocks in a list such as "0: 500Mhz *"
fn steps(card: &Path, file: &str) -> String {
    static STEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+: *(\S+)").expect("a good pattern"));
    STEP.captures_iter(&text(&card.join(file))).map(|m| m[1].to_string()).collect::<Vec<_>>().join(", ")
}

fn add_outputs(s: &mut Section, card: &Path, all: &[PathBuf]) {
    let plugs = format!("{}-", name_of(card));
    let clock = text(&card.join("gt_max_freq_mhz"));
    s.add("Highest clock", if clock.is_empty() { clock } else { format!("{clock} MHz") });
    s.add("Core clock steps", steps(&card.join("device"), "pp_dpm_sclk"));
    s.add("Memory clock steps", steps(&card.join("device"), "pp_dpm_mclk"));
    let output = |p: &PathBuf| {
        let name = name_of(p);
        let plug = name.strip_prefix(&plugs)?;
        p.join("status").exists().then(|| format!("{plug} ({})", text(&p.join("status"))))
    };
    s.add("Outputs", joined(all.iter().filter_map(output), ", "));
}

fn add_nvidia(page: &mut Page, card: &Pci, report: Option<&Node>, asked: &[nvml::Card]) {
    if let Some(report) = report {
        let found = report.children.iter().filter(|gpu| gpu.tag == "gpu" && same_place(&gpu.id, &card.address()));
        for mut sections in found.map(nvidia_sections) {
            if let Some(top) = sections.first_mut() {
                // the versions, and when it was asked
                let first = report.children.iter().filter(|v| v.children.is_empty() && usable(&v.text));
                let rows: Vec<Row> = first.map(|v| Row { name: words(&v.tag), value: v.text.clone(), private: false }).collect();
                top.rows.splice(0..0, rows);
            }
            page.sections.extend(sections);
        }
        return;
    }
    let s = page.section("NVIDIA driver");
    let mhz = |n: Option<u32>| n.filter(|n| *n > 0).map(|n| format!("{} MHz", crate::words::thousands(n.into())));
    for gpu in asked.iter().filter(|gpu| gpu.address == card.address()) {
        s.add("Video memory", gpu.total.filter(|n| *n > 0).map(human));
        s.add("Power limit", gpu.power_limit.filter(|n| *n > 0.0).map(|n| format!("{n:.0} W")));
        s.add("Highest clock", mhz(gpu.clock_most));
        s.add("Highest memory clock", mhz(gpu.memory_clock_most));
    }
    s.add("More details", "Shown when the program \"nvidia-smi\" is installed. Some distros keep it in a package of its own");
}

pub fn graphics_pages(pc: &Pc, facts: &Facts) -> Vec<Page> {
    let mut pages = vec![];
    let report = nvidia_report(pc);
    let nvidia = facts.pci.iter().any(|d| d.kind.starts_with("03") && d.vendor == "10de");
    let asked = if nvidia && report.is_none() { nvml::once(pc) } else { vec![] };
    let all = folder(&pc.path("/sys/class/drm"));
    let is_card = |c: &&PathBuf| name_of(c).strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let place = |c: &PathBuf| c.join("device").canonicalize().map(|p| name_of(&p)).unwrap_or_default();
    let cards: HashMap<String, &PathBuf> = all.iter().filter(is_card).map(|c| (place(c), c)).collect();
    for d in facts.pci.iter().filter(|d| d.kind.starts_with("03")) {
        let driver = d.driver();
        let mut page = Page::new("Graphics", d.short_name());
        let s = page.section("Graphics card");
        s.add("Chip maker", &d.vendor_name);
        s.add("Model", &d.name);
        s.add("Card maker and model", &d.board);
        s.add("Driver", if driver.is_empty() { "None in use" } else { &driver });
        if !driver.is_empty() {
            s.add("Driver version", text(&pc.path("/sys/module").join(&driver).join("version")));
        }
        s.add("Device ID", format!("{}:{}, board {}:{}", d.vendor, d.device, d.sub.0, d.sub.1));
        s.add("PCI address", d.address());
        add_pcie(s, &d.path);
        s.add("Largest memory window (BAR)", largest_window(&d.path).map(human));
        let size = |file: &str| some_number(&d.path.join(file)).map(human);
        s.add("Video memory", size("mem_info_vram_total"));
        s.add("Video memory in use", size("mem_info_vram_used"));
        s.add("Shared memory", size("mem_info_gtt_total"));
        s.add("VBIOS", text(&d.path.join("vbios_version")));
        if let Some(card) = cards.get(&d.address()) {
            add_outputs(s, card, &all);
        }
        if d.vendor == "10de" {
            add_nvidia(&mut page, d, report.as_ref(), &asked);
        }
        pages.push(page);
    }
    pages.push(drawing_page(pc));
    pages
}

/// The rest of the line that begins with these words.
fn after<'a>(out: &'a str, start: &str) -> Option<&'a str> {
    out.lines().find_map(|line| line.strip_prefix(start))
}

pub fn drawing_page(pc: &Pc) -> Page {
    let mut page = Page::new("Graphics", "OpenGL and Vulkan");
    if has_sleeping_card(pc) {
        let s = page.section("OpenGL and Vulkan");
        s.add("Not asked", "A graphics card is turned off, and the question would wake it up");
        return page;
    }
    let s = page.section("OpenGL");
    let (code, out) = pc.run_for(15.0, ["glxinfo", "-B"]);
    if code == 0 {
        s.add("Vendor", after(&out, "OpenGL vendor string: "));
        s.add("Renderer", after(&out, "OpenGL renderer string: "));
        s.add("Core profile version", after(&out, "OpenGL core profile version string: "));
        s.add("ES profile version", after(&out, "OpenGL ES profile version string: "));
    }
    if s.rows.is_empty() {
        s.add_always("OpenGL", (!pc.have("glxinfo")).then_some("Install the program \"glxinfo\" to see this"));
    }
    let s = page.section("Vulkan");
    let (code, out) = pc.run_for(15.0, ["vulkaninfo", "--summary"]);
    if code == 0 {
        s.add("Version", out.lines().find_map(|line| line.split_once("Vulkan Instance Version: ")).map(|(_, version)| version));
        add_vulkan(s, &out);
    }
    if s.rows.is_empty() {
        s.add_always("Vulkan", (!pc.have("vulkaninfo")).then_some("Install the program \"vulkaninfo\" to see this"));
    }
    page
}

/// One line for each "GPU0:" and what is written below it.
fn add_vulkan(s: &mut Section, out: &str) {
    let heading = |line: &str| line.strip_prefix("GPU").and_then(|n| n.strip_suffix(':')).is_some_and(|n| n.parse::<u32>().is_ok());
    let mut devices: Vec<HashMap<&str, &str>> = vec![];
    for line in out.lines() {
        if heading(line) {
            devices.push(HashMap::new());
        } else if let (Some(device), Some((name, value))) = (devices.last_mut(), line.split_once(" = ")) {
            device.insert(name.trim(), value.trim());
        }
    }
    for device in devices {
        let get = |name: &str, none: &'static str| device.get(name).copied().unwrap_or(none);
        let driver = format!("driver {} {}", get("driverName", "?"), get("driverInfo", ""));
        s.add(get("deviceName", "Device"), format!("Vulkan {}, {driver}", get("apiVersion", "?")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_little_xml() {
        let root = xml("<?xml version=\"1.0\" ?>\n<!DOCTYPE a SYSTEM \"b.dtd\">\n<a><b id=\"7\">x &amp; y</b><c/><!-- <d> --></a>").unwrap();
        assert_eq!((root.tag.as_str(), root.children.len()), ("a", 2));
        assert_eq!((root.children[0].id.as_str(), root.children[0].text.as_str()), ("7", "x & y"));
        for broken in ["", "no tags", "<a><b></a>", "<a>", "<a", "</a>", "<!-- <a></a>"] {
            assert_eq!(xml(broken), None, "{broken}");
        }
    }

    #[test]
    fn lines_that_the_driver_leaves_empty() {
        assert!(["N/A", "[N/A]", "[Not Supported]", "", "None"].iter().all(|v| !usable(v)));
        assert!(usable("30 %") && usable("Not here"));
        assert_eq!((words("fb_memory_usage"), words("max_link_gen")), ("Video memory usage".into(), "Highest link generation".into()));
    }

    #[test]
    fn a_card_that_nobody_uses() {
        let rows = |inside: &str| {
            let sections = nvidia_sections(&xml(&format!("<gpu>{inside}</gpu>")).unwrap());
            sections.into_iter().flat_map(|s| s.rows).map(|r| (r.name, r.value)).collect::<Vec<_>>()
        };
        assert_eq!(rows("<processes>\n\t</processes>"), [("Running now".to_string(), "None".to_string())]);
        assert!(rows("<processes>N/A</processes><supported_clocks>N/A</supported_clocks>").is_empty());
    }

    #[test]
    fn what_draws() {
        let folder = tempfile::tempdir().unwrap();
        let gl = "name of display: :0\nOpenGL vendor string: Mesa\nOpenGL renderer string: llvmpipe\nOpenGL ES profile version string: 3.2";
        let vulkan = "Vulkan Instance Version: 1.4.309\n\nDevices:\n========\nGPU0:\n\tapiVersion         = 1.4.303\n\t\
                      deviceName         = Sample Card\n\tdriverName         = NVIDIA\n\tdriverInfo         = 575.64.05";
        let pc = Pc::pretend(folder.path()).programs(&[("glxinfo", 0, gl), ("vulkaninfo", 0, vulkan)]);
        let page = drawing_page(&pc);
        assert_eq!(page.value(Some("OpenGL"), "Renderer"), Some("llvmpipe"));
        assert_eq!(page.value(Some("OpenGL"), "ES profile version"), Some("3.2"));
        assert_eq!(page.value(Some("Vulkan"), "Version"), Some("1.4.309"));
        assert_eq!(page.value(Some("Vulkan"), "Sample Card"), Some("Vulkan 1.4.303, driver NVIDIA 575.64.05"));
        let page = drawing_page(&Pc::pretend(folder.path()));
        assert_eq!(page.value(None, "OpenGL"), Some("Install the program \"glxinfo\" to see this"));
    }

    /// Two cards of NVIDIA, of which one may have turned itself off.
    #[test]
    fn a_card_that_is_off_stays_off() {
        use std::sync::{Arc, Mutex};
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        for (place, power) in [("0000:01:00.0", "active"), ("0000:02:00.0", "suspended"), ("0000:03:00.0", "active")] {
            let card = format!("/sys/bus/pci/devices/{place}");
            for (name, text) in [("vendor", "0x10de"), ("class", "0x030000"), ("power/runtime_status", power)] {
                pc.put(&format!("{card}/{name}"), text);
            }
            std::os::unix::fs::symlink("../../../drivers/nvidia", pc.path(&card).join("driver")).unwrap();
        }
        let asked = Arc::new(Mutex::new(vec![]));
        let log = asked.clone();
        let pc = pc.answers(move |cmd| {
            log.lock().unwrap().push(cmd.join(" "));
            let one = cmd.last().unwrap();
            (cmd[0] == "nvidia-smi").then(|| (0, format!("<log><driver_version>1</driver_version><gpu id=\"{one}\"><a>b</a></gpu></log>")))
        });
        let report = nvidia_report(&pc).unwrap();
        assert_eq!(report.children.iter().filter(|c| c.tag == "gpu").map(|c| c.id.as_str()).collect::<Vec<_>>(), ["0000:01:00.0", "0000:03:00.0"]);
        let page = drawing_page(&pc);
        assert_eq!(page.sections.len(), 1);
        assert_eq!(*asked.lock().unwrap(), ["nvidia-smi -q -x -i 0000:01:00.0", "nvidia-smi -q -x -i 0000:03:00.0"]);
        pc.put("/sys/bus/pci/devices/0000:02:00.0/power/runtime_status", "active");
        asked.lock().unwrap().clear();
        nvidia_report(&pc).unwrap();
        assert_eq!(*asked.lock().unwrap(), ["nvidia-smi -q -x"]);
    }
}
