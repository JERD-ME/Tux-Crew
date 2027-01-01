// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages about the drives: what they are, how healthy they say they are, and what is on them.

use serde_json::Value;

use super::memory::chosen;
use super::*;
use crate::disks::is_vault;
use crate::drives::{is_busy, places_of};
use crate::odd;

/// Is this a part of another drive, or no drive at all?
fn inside(name: &str) -> bool {
    let chip = name.strip_prefix("mmcblk").map(|rest| rest.trim_start_matches(|c: char| c.is_ascii_digit()));
    ["loop", "ram", "zram", "dm-", "md", "bcache", "zd", "nbd", "fd"].iter().any(|start| name.starts_with(start))
        || chip.is_some_and(|rest| rest.starts_with("boot") || rest.starts_with("rpmb"))
}

/// The size of a drive in /sys/block, in pieces of 512 bytes. 0 for one that isn't real or has no disc in it.
fn sectors(block: &Path) -> u64 {
    let size = number(&block.join("size")).and_then(|n| u64::try_from(n).ok()).unwrap_or(0);
    if size == 0 || inside(&name_of(block)) || text(&block.join("hidden")) == "1" { 0 } else { size }
}

/// sda and its model, with the device's name behind it when there are several of the same model.
pub fn drive_names(pc: &Pc) -> Vec<(String, String)> {
    let real = |b: &PathBuf| {
        let name = name_of(b);
        if name.starts_with("sr") || sectors(b) == 0 {
            return None;
        }
        let model = text(&b.join("device/model"));
        Some((name.clone(), if model.is_empty() { name } else { model }))
    };
    let found: Vec<(String, String)> = folder(&pc.path("/sys/block")).iter().filter_map(real).collect();
    let twins = |model: &str| found.iter().filter(|(_, m)| m == model).count() > 1;
    found.iter().map(|(name, model)| (name.clone(), if twins(model) { format!("{model} ({name})") } else { model.clone() })).collect()
}

/// A number with commas, as it is or as a text.
fn whole(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())
}

fn word(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().into()).filter(|text: &String| !text.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn commas(n: u64) -> String {
    crate::words::thousands(n.into())
}

/// smartctl's report, in words.
fn smart_sections(raw: &str) -> Vec<Section> {
    let Ok(d) = serde_json::from_str::<Value>(raw) else { return vec![] };
    let mut s = Section::new("Health (SMART)");
    let verdict = d["smart_status"]["passed"].as_bool();
    s.add("Drive's own verdict", verdict.map(|good| if good { "Healthy" } else { "FAILING: back up your files now" }));
    let log = &d["nvme_smart_health_information_log"];
    let get = |name: &str| whole(&log[name]);
    s.add("Wear", get("percentage_used").map(|n| format!("{n}% of its rated life used")));
    let least = get("available_spare_threshold").map_or("?".into(), |n| n.to_string());
    s.add("Spare blocks left", get("available_spare").map(|n| format!("{n}% (warning below {least}%)")));
    s.add("Temperature", d["temperature"]["current"].as_i64().map(|n| format!("{n} °C")));
    let hours = whole(&d["power_on_time"]["hours"]);
    s.add("Powered on", hours.map(|n| format!("{} hours ({} days)", commas(n), grouped(n as f64 / 24.0, 0))));
    s.add("Times switched on", whole(&d["power_cycle_count"]));
    // Counted in thousands of 512 bytes
    let data = |name: &str| get(name).map(|n| human(n as f64 * 512_000.0));
    s.add("Written", data("data_units_written"));
    s.add("Read", data("data_units_read"));
    s.add("Unsafe shutdowns", get("unsafe_shutdowns").map(commas));
    s.add("Media errors", get("media_errors").map(commas));
    s.add("Error log entries", get("num_err_log_entries").map(commas));
    s.add("Critical warnings", get("critical_warning").map(commas));
    s.add("Minutes too warm", get("warning_temp_time").map(commas));
    s.add("Minutes far too warm", get("critical_comp_time").map(commas));

    let mut values = Section::new("SMART values: now, worst, limit, raw");
    for a in d["ata_smart_attributes"]["table"].as_array().into_iter().flatten() {
        let name = word(&a["name"]).unwrap_or("?".into()).replace('_', " ");
        let [now, worst, limit, raw] = [&a["value"], &a["worst"], &a["thresh"], &a["raw"]["string"]].map(|v| word(v).unwrap_or("?".into()));
        let failed = word(&a["when_failed"]).map(|when| format!("  {when}")).unwrap_or_default();
        values.add(name, format!("{now}, {worst}, {limit}, {raw}{failed}"));
    }

    let mut from = Section::new("From the drive");
    from.add("Model family", word(&d["model_family"]));
    let nvme = word(&d["nvme_version"]["string"]).map(|version| format!("NVMe {version}"));
    from.add("Standard", nvme.or_else(|| word(&d["sata_version"]["string"])));
    from.add("Interface speed", word(&d["interface_speed"]["current"]["string"]));
    from.add("Spins at", whole(&d["rotation_rate"]).filter(|n| *n > 0).map(|n| format!("{n} rpm")));
    from.add("Trim", d["trim"]["supported"].as_bool().map(yes));
    [s, values, from].into_iter().filter(|s| !s.rows.is_empty()).collect()
}

/// Everything on a disk: its partitions, and what is inside them.
fn parts_of<'a>(disk: &str, tree: &'a Value) -> Vec<&'a Value> {
    fn inside<'a>(node: &'a Value, found: &mut Vec<&'a Value>) {
        for child in node["children"].as_array().into_iter().flatten() {
            found.push(child);
            inside(child, found);
        }
    }
    let mut found = vec![];
    if let Some(node) = tree.as_array().into_iter().flatten().find(|n| n["name"] == disk) {
        // A disk without partitions can have a file system of its own
        found.extend(word(&node["fstype"]).map(|_| node));
        inside(node, &mut found);
    }
    found
}

/// The names that installers and programs for partitions give, in small letters.
const OF_INSTALLERS: [&str; 24] = [
    "efi system partition",
    "efi system",
    "efi",
    "esp",
    "bios boot partition",
    "bios boot",
    "bios_grub",
    "primary",
    "logical",
    "root",
    "boot",
    "home",
    "swap",
    "data",
    "linux",
    "linux filesystem",
    "linux swap",
    "linux lvm",
    "linux raid",
    "fedora",
    "ubuntu",
    "basic data partition",
    "microsoft basic data",
    "microsoft reserved partition",
];

/// With btrfs, one partition can be at a dozen places. The first one is that of the system, if it holds it.
const PLACES: usize = 4;

/// Does Linux run from here? None: that can't be said, such as with ZFS, or with btrfs on several drives.
fn holds_system(pc: &Pc, parts: &[&Value]) -> Option<bool> {
    // "/sysroot" is where the systems that are one image have it
    if parts.iter().any(|p| places_of(p).iter().any(|place| place == "/" || place == "/sysroot")) {
        return Some(true);
    }
    let unclear = |p: &&Value| {
        let get = |key: &str| word(&p[key]).unwrap_or_default();
        ["btrfs", "bcachefs", "zfs_member"].contains(&&get("fstype")[..]) && is_busy(pc, &get("fstype"), &get("uuid"), &places_of(p), false)
    };
    (!parts.iter().any(unclear)).then_some(false)
}

fn add_partition(s: &mut Section, p: &Value) {
    let Some(name) = word(&p["name"]) else { return };
    let kind = joined([word(&p["fstype"]), word(&p["fsver"])].into_iter().flatten(), " ");
    let kind = if kind.is_empty() { word(&p["type"]).unwrap_or_default() } else { kind };
    let used = whole(&p["fsused"]).map(|n| format!(", {} used", human(n))).unwrap_or_default();
    let places = places_of(p);
    let more = if places.len() > PLACES { ", …" } else { "" };
    let place = if places.is_empty() { String::new() } else { format!(", at {}{more}", places[..places.len().min(PLACES)].join(", ")) };
    let text = format!("{}, {kind}{used}{place}", human(whole(&p["size"]).unwrap_or(0)));
    if places.iter().chain([&String::new()]).any(|place| is_vault(&format!("/dev/mapper/{name}"), place)) {
        return s.add_private(name, Some(text)); // who has such a volume, and how large it is, is nobody's business
    }
    s.add(name.as_str(), text);
    // The label is a name that people gave. That of the partition mostly comes from the installer
    match (word(&p["label"]), word(&p["partlabel"])) {
        (None, Some(label)) if OF_INSTALLERS.contains(&&label.to_lowercase()[..]) => s.add(format!("{name} label"), label),
        (label, of_partition) => s.add_private(format!("{name} label"), label.or(of_partition)),
    }
    s.add_private(format!("{name} UUID"), word(&p["uuid"]));
}

fn kind_of(b: &Path, name: &str) -> &'static str {
    if name.starts_with("sr") {
        word!("Optical")
    } else if name.starts_with("vd") || name.starts_with("xvd") {
        word!("Virtual disk")
    } else if name.starts_with("mmcblk") {
        word!("Memory card or eMMC")
    } else if name.starts_with("nvme") {
        word!("SSD (NVMe)")
    } else if b.canonicalize().is_ok_and(|real| real.to_string_lossy().contains("/usb")) {
        word!("USB drive")
    } else if text(&b.join("queue/rotational")) == "1" {
        word!("Hard disk")
    } else {
        "SSD"
    }
}

/// root: what the admin helper found out about their health.
pub fn drive_pages(pc: &Pc, root: Option<&Root>) -> Vec<Page> {
    let fits = |said: &Value| said.get("blockdevices").is_some_and(|rows| odd::rows_with(rows, "name"));
    // lsblk before 2.37 only knows one place for each, and before 2.33 not how much is in use. It refuses a question with a name it doesn't know
    let more = ["FSVER,FSUSED,FSSIZE,MOUNTPOINTS", "FSVER,FSUSED,FSSIZE,MOUNTPOINT", "MOUNTPOINT"];
    let knows = |names: &&str| pc.run_for(20.0, ["lsblk", "-J", "-o", names]).0 == 0;
    let more = more.iter().find(|names| knows(names)).unwrap_or(&more[2]);
    let wanted = &format!("NAME,TYPE,SIZE,FSTYPE,LABEL,UUID,PARTLABEL,{more}")[..];
    let listed = odd::json(pc, &["SYSTEM INFO"], 20.0, &["lsblk", "-J", "-b", "-o", wanted], fits);
    let mut pages = vec![];
    for b in folder(&pc.path("/sys/block")) {
        let (name, size) = (name_of(&b), sectors(&b).saturating_mul(512));
        if size == 0 {
            continue;
        }
        let dev = b.join("device");
        let first = |names: [&str; 2]| names.iter().map(|n| text(&dev.join(n))).find(|t| !t.is_empty());
        let model = first(["model", "name"]).unwrap_or_else(|| name.clone());
        let mut page = Page::new("Drives", format!("{model} ({})", human(size)));
        let s = page.section("Drive");
        s.add("Model", &model);
        s.add("Maker", Some(text(&dev.join("vendor"))).filter(|v| !v.starts_with("0x") && !v.starts_with("ATA")));
        s.add("Size", format!("{} ({} GB as sold)", human(size), grouped(size as f64 / 1e9, 0)));
        s.add("Kind", kind_of(&b, &name));
        s.add_always("Firmware", first(["firmware_rev", "rev"]));
        s.add_private("Serial number", text(&dev.join("serial")));
        s.add("Device", format!("/dev/{name}"));
        s.add("Removable", yes(text(&b.join("removable")) == "1"));
        if name.starts_with("nvme") {
            add_pcie(s, &dev.join("device"));
        }
        let queue = |what: &str| text(&b.join("queue").join(what));
        s.add("Block size", format!("{} bytes, physically {}", queue("logical_block_size"), queue("physical_block_size")));
        s.add("Scheduler", chosen(&queue("scheduler")));
        s.add("Trim", yes(some_number(&b.join("queue/discard_max_bytes")).is_some()));
        s.add("Write cache", queue("write_cache"));
        let stat: Vec<u64> = text(&b.join("stat")).split_whitespace().map_while(|n| n.parse().ok()).collect();
        s.add("Read since start-up", stat.get(2).map(|n| human(n.saturating_mul(512))));
        s.add("Written since start-up", stat.get(6).map(|n| human(n.saturating_mul(512))));

        let found = root.and_then(|root| root.smart.get(&name)).map(|raw| smart_sections(raw)).unwrap_or_default();
        if found.is_empty() && !name.starts_with("sr") {
            let why = match root {
                None => PASSWORD,
                Some(_) if !pc.have("smartctl") => word!("Install the package \"smartmontools\" to see this"),
                Some(_) => word!("This drive doesn't report it"),
            };
            page.section("Health (SMART)").add("Wear, hours and errors", why);
        }
        page.sections.extend(found);
        if let Some(listed) = &listed {
            let on_it = parts_of(&name, &listed["blockdevices"]);
            page.sections[0].add("Holds the system", holds_system(pc, &on_it).map(yes));
            let parts = page.section("Partitions");
            on_it.into_iter().for_each(|part| add_partition(parts, part));
        }
        pages.push(page);
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Fedora and openSUSE set it up: one partition is at many places, and lsblk names the last one first.
    #[test]
    fn where_the_system_is() {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        pc.put("/sys/fs/btrfs/ab-12/label", "");
        let holds = |parts: &str| {
            let parts: Value = serde_json::from_str(parts).unwrap();
            holds_system(&pc, &parts.as_array().unwrap().iter().collect::<Vec<_>>())
        };
        assert_eq!(holds(r#"[{"fstype": "vfat", "mountpoints": ["/boot/efi"]}, {"fstype": "btrfs", "mountpoints": ["/home", "/"]}]"#), Some(true));
        assert_eq!(holds(r#"[{"fstype": "xfs", "mountpoints": ["/var", "/sysroot", "/etc"]}]"#), Some(true));
        assert_eq!(holds(r#"[{"fstype": "ext4", "mountpoint": "/"}]"#), Some(true)); // an older lsblk
        assert_eq!(holds(r#"[{"fstype": "ext4", "mountpoints": ["/home"]}, {"fstype": "ntfs", "mountpoints": [null]}]"#), Some(false));
        // the second drive of a file system that is mounted, and one that isn't
        assert_eq!(holds(r#"[{"fstype": "btrfs", "uuid": "ab-12", "mountpoints": [null]}]"#), None);
        assert_eq!(holds(r#"[{"fstype": "btrfs", "uuid": "cd-34", "mountpoints": [null]}]"#), Some(false));
        assert_eq!(holds(r#"[{"fstype": "zfs_member", "mountpoints": [null]}]"#), None);
        let row = |places: &str| {
            let mut s = Section::new("Partitions");
            add_partition(
                &mut s,
                &serde_json::from_str(&format!(r#"{{"name": "sda2", "size": 1024, "fstype": "btrfs", "mountpoints": {places}}}"#)).unwrap(),
            );
            s.value("sda2").unwrap().to_string()
        };
        assert_eq!(row(r#"["/home", "/"]"#), "1 KB, btrfs, at /, /home");
        assert!(row(r#"["/var", "/home", "/.snapshots", "/", "/srv", "/opt"]"#).ends_with(", at /, /.snapshots, /home, /opt, …"));
        // an open volume of VeraCrypt isn't in a text for others
        let mut s = Section::new("Partitions");
        add_partition(&mut s, &serde_json::from_str(r#"{"name": "veracrypt1", "size": 1024, "fstype": "ext4", "label": "TAXES"}"#).unwrap());
        assert!(s.rows.iter().all(|row| row.private) && s.rows.len() == 1);
    }

    #[test]
    fn a_hard_disk() {
        let raw = r#"{"smart_status": {"passed": false}, "power_on_time": {"hours": 48000}, "rotation_rate": 7200, "trim": {"supported": false},
            "sata_version": {"string": "SATA 3.3"}, "ata_smart_attributes": {"table": [
            {"name": "Reallocated_Sector_Ct", "value": 1, "worst": 1, "thresh": 10, "raw": {"string": "4000"}, "when_failed": "now"}]}}"#;
        let sections = smart_sections(raw);
        assert_eq!(sections[0].value("Drive's own verdict"), Some("FAILING: back up your files now"));
        assert_eq!(sections[0].value("Powered on"), Some("48,000 hours (2,000 days)"));
        assert_eq!(sections[1].value("Reallocated Sector Ct"), Some("1, 1, 10, 4000  now"));
        assert_eq!((sections[2].value("Standard"), sections[2].value("Spins at")), (Some("SATA 3.3"), Some("7200 rpm")));
        for odd in ["", "[]", "{}", r#"{"smart_status": 5, "temperature": []}"#] {
            assert!(smart_sections(odd).is_empty(), "{odd}");
        }
    }

    #[test]
    fn what_is_inside_a_partition() {
        let tree: Value = serde_json::from_str(
            r#"[{"name": "sda", "children": [{"name": "sda1", "children": [{"name": "luks-1", "fstype": "ext4"}]}]},
                {"name": "sdb", "fstype": "vfat"}]"#,
        )
        .unwrap();
        let names = |disk| parts_of(disk, &tree).iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>();
        assert_eq!((names("sda"), names("sdb"), names("sdc")), (vec!["sda1", "luks-1"], vec!["sdb"], vec![]));
    }
}
