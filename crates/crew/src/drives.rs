// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The drives of this PC and what is on them: mounting, unlocking and taking away with udisks. The rest is only shown: fstab, crypttab, RAID, LVM.

use std::collections::BTreeMap;
use std::path::Path;

use crew_base::stick::COMES_AND_GOES;
use serde_json::Value;

use crate::odd;
use crate::pc::{Emit, Pc, Stopper};
use crate::step::{Job, ended, job};
use crate::text::{capital, human};
use crate::tr;

/// A drive, or a part of one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    /// Such as "/dev/sda1".
    pub path: String,
    /// "disk", "part", "crypt", "lvm", "raid1", "rom".
    pub kind: String,
    pub size: u64,
    /// The file system, such as "ext4". "" when there is none.
    pub holds: String,
    pub label: String,
    pub places: Vec<String>,
    /// How much of it is in use.
    pub used: Option<u64>,
    pub model: String,
    /// It can be taken away while the PC runs.
    pub plugged: bool,
    pub read_only: bool,
    /// Something works with it that lsblk doesn't show as a place: it is one of several disks of the same btrfs, or of a ZFS pool, or of a RAID or
    /// LVM that is at work.
    pub busy: bool,
    /// What is in it, such as the parts of a disk or what an encrypted one holds.
    pub inside: Vec<Block>,
}

/// What can be done with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Can {
    Mount,
    Unmount,
    Unlock,
    Lock,
    TakeAway,
    /// The test that is built into it. The page knows whether it can, and whether one runs.
    Test,
    StopTest,
}

impl Block {
    pub fn all(&self) -> Vec<&Block> {
        std::iter::once(self).chain(self.inside.iter().flat_map(Block::all)).collect()
    }

    fn is_free_to_go(&self) -> bool {
        let goes = |place: &String| COMES_AND_GOES.iter().any(|folder| place.starts_with(folder));
        self.all().iter().all(|b| !b.busy && b.places.iter().all(goes))
    }

    /// The name of a whole drive that can have a self-test, such as "nvme0n1".
    pub fn tested(&self) -> Option<&str> {
        let name = self.path.strip_prefix("/dev/")?;
        (self.kind == "disk" && ["sd", "nvme", "hd"].iter().any(|start| name.starts_with(start))).then_some(name)
    }

    /// Udisks opens these with a password.
    fn is_encrypted(&self) -> bool {
        ["crypto_LUKS", "BitLocker"].contains(&self.holds.as_str())
    }

    pub fn can(&self) -> Vec<Can> {
        let mut can = vec![];
        let files = !["", "crypto_LUKS", "BitLocker", "swap", "LVM2_member", "linux_raid_member", "zfs_member", "isw_raid_member"]
            .contains(&self.holds.as_str());
        if files && !self.busy && self.places.is_empty() && self.inside.is_empty() {
            can.push(Can::Mount);
        }
        if !self.places.is_empty() && self.places.iter().all(|place| COMES_AND_GOES.iter().any(|folder| place.starts_with(folder))) {
            can.push(Can::Unmount);
        }
        if self.is_encrypted() {
            if self.inside.is_empty() {
                can.push(Can::Unlock);
            } else if self.all().iter().all(|b| b.places.is_empty()) {
                can.push(Can::Lock);
            }
        }
        if self.kind == "disk" && self.plugged && self.is_free_to_go() {
            can.push(Can::TakeAway);
        }
        can
    }
}

/// Where it is mounted. lsblk before 2.37 only names the last place.
pub(crate) fn places_of(row: &Value) -> Vec<String> {
    let one = |place: &Value| place.as_str().map(|place| place.trim().to_string());
    let listed = row.get("mountpoints").and_then(Value::as_array).map(|all| all.iter().filter_map(one).collect());
    let mut places: Vec<String> = listed.unwrap_or_else(|| row.get("mountpoint").and_then(one).into_iter().collect());
    places.retain(|place| !place.is_empty());
    places.sort();
    places.dedup();
    places
}

/// Does something work with it, although no place is named? inside: something lies on it, such as an active RAID.
pub(crate) fn is_busy(pc: &Pc, holds: &str, uuid: &str, places: &[String], inside: bool) -> bool {
    match holds {
        // the kernel has a folder for each file system that is mounted, and lsblk only names the place for one of its disks
        "btrfs" | "bcachefs" => places.is_empty() && !uuid.is_empty() && pc.exists(format!("/sys/fs/{holds}/{uuid}")),
        "zfs_member" => true, // only ZFS knows whether the pool is at work
        "LVM2_member" => inside,
        _ => holds.ends_with("_raid_member") && inside,
    }
}

fn block(pc: &Pc, row: &Value, plugged: bool) -> Option<Block> {
    let word = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_string();
    let yes = |key: &str| row.get(key).is_some_and(|v| v.as_bool() == Some(true) || v.as_str() == Some("1"));
    let number = |key: &str| row.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()));
    let kind = word("type");
    if kind == "loop" && row.get("children").is_none() && word("fstype").is_empty() {
        return None; // empty ones are always there
    }
    let plugged = plugged || kind == "disk" && (yes("hotplug") || yes("rm") || word("tran") == "usb");
    let places = places_of(row);
    let inside: Vec<Block> =
        row.get("children").and_then(Value::as_array).map(|all| all.iter().filter_map(|row| block(pc, row, plugged)).collect()).unwrap_or_default();
    // that of the whole file system, which can be on several disks
    let shared = word("fstype") == "btrfs" && pc.list(format!("/sys/fs/btrfs/{}/devices", word("uuid"))).len() > 1;
    let size = number("size").unwrap_or_default();
    Some(Block {
        path: [word("path"), word("name")].into_iter().find(|path| !path.is_empty()).unwrap_or_default(),
        busy: is_busy(pc, &word("fstype"), &word("uuid"), &places, !inside.is_empty()),
        size,
        holds: word("fstype"),
        label: Some(word("label")).filter(|text| !text.is_empty()).unwrap_or_else(|| word("partlabel")),
        places,
        used: number("fsused").filter(|used| !shared && *used <= size),
        model: [word("vendor"), word("model")].join(" ").trim().to_string(),
        plugged,
        read_only: yes("ro"),
        inside,
        kind,
    })
    .filter(|b| b.path.starts_with("/dev/") && !["/dev/zram", "/dev/ram", "/dev/fd"].iter().any(|own| b.path.starts_with(own)))
    .filter(|b| b.size > 0 && !b.places.iter().any(|place| place.starts_with("/snap/") || place.starts_with("/var/lib/snapd/")))
}

/// None: lsblk doesn't answer.
pub fn read(pc: &Pc) -> Option<Vec<Block>> {
    // Only with the column NAME does it say what is inside of what. lsblk before 2.37 only knows one place for each, and before 2.33 neither the path
    // nor how much is in use
    let ask = |columns: &str| {
        let columns = format!("{columns},TYPE,SIZE,FSTYPE,UUID,LABEL,PARTLABEL,VENDOR,MODEL,HOTPLUG,RM,RO,TRAN");
        Some(pc.run_for(20.0, ["lsblk", "--json", "-b", "-p", "-o", &columns])).filter(|(code, _)| *code == 0)
    };
    let (_, text) = ask("NAME,PATH,MOUNTPOINTS,FSUSED").or_else(|| ask("NAME,PATH,MOUNTPOINT,FSUSED")).or_else(|| ask("NAME,MOUNTPOINT"))?;
    let fits = |said: &Value| said.get("blockdevices").is_some_and(|rows| odd::rows_with(rows, "path") || odd::rows_with(rows, "name"));
    let all: Option<Value> = serde_json::from_str(&text).ok().filter(fits);
    odd::note(pc, &["DRIVES"], &["lsblk", "--json"], &text, all.is_some());
    let all = all?;
    let mut found: Vec<Block> = all.get("blockdevices")?.as_array()?.iter().filter_map(|row| block(pc, row, false)).collect();
    found.sort_by_key(|b| !b.plugged);
    Some(found)
}

// ---------- what is only shown ----------------------------------------------------

/// A line of fstab or crypttab in words: what, where, and how.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub what: String,
    pub place: String,
    pub how: String,
    /// It isn't there right now, and the PC may wait for it at the next start.
    pub gone: bool,
}

/// Names such as UUID=… stand below /dev/disk.
fn is_there(pc: &Pc, name: &str) -> bool {
    let Some((key, value)) = name.split_once('=') else { return !name.starts_with("/dev/") || pc.exists(name) };
    let folder = match key {
        "UUID" => "by-uuid",
        "LABEL" => "by-label",
        "PARTUUID" => "by-partuuid",
        "PARTLABEL" => "by-partlabel",
        _ => return true,
    };
    let value = value.trim_matches('"');
    let folder = format!("/dev/disk/{folder}");
    !pc.exists(&folder) || pc.exists(format!("{folder}/{value}")) || value.contains(['\\', ' ', '/'])
}

pub fn table(pc: &Pc) -> Vec<Row> {
    let mut rows = vec![];
    for line in pc.read("/etc/fstab").unwrap_or_default().lines().filter(|line| !line.trim_start().starts_with('#')) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [what, place, kind, options, ..] = words[..] else { continue };
        let gone = !is_there(pc, what) && !options.split(',').any(|o| ["nofail", "noauto"].contains(&o));
        rows.push(Row { what: what.into(), place: place.replace("\\040", " "), how: format!("{kind}, {options}"), gone });
    }
    for line in pc.read("/etc/crypttab").unwrap_or_default().lines().filter(|line| !line.trim_start().starts_with('#')) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [name, what, rest @ ..] = &words[..] else { continue };
        let gone = !is_there(pc, what) && !rest.iter().any(|o| o.contains("nofail") || o.contains("noauto"));
        let by_hand = rest.get(1).is_some_and(|options| options.split(',').any(|o| o == "noauto"));
        let when = if by_hand { tr!("unlocked by hand") } else { tr!("unlocked at the start") };
        let how = rest.get(1).map_or_else(|| when.clone(), |options| format!("{when}, {options}"));
        rows.push(Row { what: (*what).into(), place: format!("/dev/mapper/{name}"), how, gone });
    }
    rows
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaidState {
    Whole,
    /// It works without one of its disks, or without several.
    Lacks,
    Stopped,
}

/// A software RAID from /proc/mdstat: its name, its kind, and how it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Raid {
    pub name: String,
    pub about: String,
    pub state: RaidState,
}

pub fn raids(pc: &Pc) -> Vec<Raid> {
    let text = pc.read("/proc/mdstat").unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let mut found = vec![];
    for (n, line) in lines.iter().enumerate() {
        let Some((name, about)) = line.split_once(" : ").filter(|(name, _)| name.starts_with("md")) else { continue };
        let below: Vec<&str> = lines[n + 1..].iter().take_while(|line| line.starts_with(' ')).map(|line| line.trim()).collect();
        // such as [UU_]: one of three is missing
        let state = below.iter().flat_map(|line| line.split_whitespace()).rfind(|w| w.starts_with("[U") || w.starts_with("[_"));
        let runs = about.starts_with("active");
        if !runs && below.first().is_some_and(|line| line.contains("external:")) {
            continue; // only the frame around the arrays of a mainboard's RAID, which never starts itself
        }
        let state = match state {
            _ if !runs => RaidState::Stopped,
            Some(state) if state.contains('_') => RaidState::Lacks,
            _ => RaidState::Whole,
        };
        found.push(Raid { name: name.into(), about: format!("{about}, {}", below.join(", ")).trim_end_matches(", ").into(), state });
    }
    found
}

/// The action of the admin helper for what only root can see.
pub const LOOK: &str = "look-drives";

/// What it says about LVM and encrypted drives: a title and its lines.
pub fn rest(lines: &[String]) -> Vec<(String, Vec<String>)> {
    let mut found: Vec<(String, Vec<String>)> = vec![];
    for line in lines {
        match line.strip_prefix("@@ ") {
            Some(title) => found.push((title.into(), vec![])),
            None => found.last_mut().into_iter().for_each(|(_, body)| body.push(line.clone())),
        }
    }
    found.retain(|(_, body)| body.iter().any(|line| !line.trim().is_empty()));
    found
}

// ---------- doing something -------------------------------------------------------

fn udisks(pc: &Pc, emit: &mut dyn Emit, words: &[&str], input: Option<&str>) -> bool {
    let cmd: Vec<&str> = std::iter::once("udisksctl").chain(words.iter().copied()).collect();
    pc.stream_with(&cmd, emit, input, &Stopper::default()) == 0
}

/// This one, as it is now. The list can be older than the stick that is in the PC now, and that has the same path.
fn still(pc: &Pc, old: &Block, emit: &mut dyn Emit) -> Option<Block> {
    let all = read(pc)?;
    let Some(now) = all.iter().flat_map(Block::all).find(|b| b.path == old.path) else {
        emit.line(&tr!("It isn't there any more."));
        return None;
    };
    let same = |b: &Block| (b.size, b.kind.clone(), b.model.clone(), b.holds.clone(), b.label.clone());
    if same(now) != same(old) {
        emit.line(&tr!("Another drive is in its place now, so nothing was done. Rescan first."));
        return None;
    }
    Some(now.clone())
}

pub fn mount(b: Block) -> Job {
    job(move |pc, emit| if still(pc, &b, emit).is_some() && udisks(pc, emit, &["mount", "-b", &b.path], None) { ended::DONE } else { ended::FAILED })
}

pub fn unmount(b: Block) -> Job {
    job(
        move |pc, emit| {
            if still(pc, &b, emit).is_some() && udisks(pc, emit, &["unmount", "-b", &b.path], None) { ended::DONE } else { ended::FAILED }
        },
    )
}

/// The password goes in over a pipe, because everybody can see the words of a command.
pub fn unlock(b: Block, password: String) -> Job {
    job(move |pc, emit| {
        if still(pc, &b, emit).is_none() {
            return ended::FAILED;
        }
        let done = udisks(pc, emit, &["unlock", "-b", &b.path, "--key-file", "/dev/stdin"], Some(&password));
        if done {
            return ended::DONE;
        }
        emit.line(&tr!("It wasn't unlocked. Most of the time the password is wrong."));
        ended::FAILED
    })
}

pub fn lock(b: Block) -> Job {
    job(move |pc, emit| if still(pc, &b, emit).is_some() && udisks(pc, emit, &["lock", "-b", &b.path], None) { ended::DONE } else { ended::FAILED })
}

/// Can the drive be turned off? A card reader stays on, but its card can be taken out. None: udisks doesn't say it.
fn can_be_turned_off(pc: &Pc, path: &str) -> Option<bool> {
    let property = |words: [&str; 3], name: &str| -> Option<String> {
        let (code, text) = pc.run_for(20.0, [&["udisksctl"], &words[..]].concat());
        let line = text.lines().filter(|_| code == 0).find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(':'));
        line.map(|value| value.trim().trim_matches('\'').to_string())
    };
    let drive = property(["info", "-b", path], "Drive")?;
    let said = property(["info", "-p", drive.strip_prefix("/org/freedesktop/UDisks2/")?], "CanPowerOff")?;
    ["true", "false"].contains(&said.as_str()).then_some(said == "true")
}

/// Unmounts and locks everything on a drive, and turns it off. Stops at the first thing that is still in use.
pub fn take_away(b: Block) -> Job {
    job(move |pc, emit| {
        let Some(drive) = still(pc, &b, emit) else { return ended::FAILED };
        let path = &drive.path;
        if !drive.can().contains(&Can::TakeAway) {
            emit.line(&tr!("The system uses something on it right now."));
            return ended::FAILED;
        }
        let mut all = drive.all();
        all.reverse(); // what is in an encrypted one comes first
        for b in all {
            if !b.places.is_empty() && !udisks(pc, emit, &["unmount", "-b", &b.path], None) {
                return ended::FAILED;
            }
            if b.is_encrypted() && !b.inside.is_empty() && !udisks(pc, emit, &["lock", "-b", &b.path], None) {
                return ended::FAILED;
            }
        }
        if can_be_turned_off(pc, path) == Some(false) {
            emit.line(&tr!("It can't be turned off, but nothing on it is in use any more. You can take it out now."));
            return ended::DONE;
        }
        if !udisks(pc, emit, &["power-off", "-b", path], None) {
            emit.line(&tr!("It wasn't turned off, so something may still be in use on it. Don't take it out yet."));
            return ended::FAILED;
        }
        emit.line(&tr!("You can unplug it now."));
        ended::DONE
    })
}

/// "ext4, 12 GB of 50 GB in use".
pub fn words(b: &Block) -> String {
    let mut parts = vec![match b.holds.as_str() {
        "" => String::new(),
        _ if b.is_encrypted() && b.inside.is_empty() => capital(&tr!("encrypted, locked")),
        _ if b.is_encrypted() => capital(&tr!("encrypted, open")),
        "swap" => tr!("swap"),
        "LVM2_member" => capital(&tr!("part of LVM")),
        "linux_raid_member" => capital(&tr!("part of a RAID")),
        other => other.into(),
    }];
    parts.push(match b.used {
        Some(used) if !b.places.is_empty() => tr!("{used} of {size} in use", used = human(used), size = human(b.size)),
        _ => human(b.size),
    });
    if b.read_only {
        parts.push(tr!("read-only"));
    }
    parts.retain(|part| !part.is_empty());
    parts.join(", ")
}

/// By what people know it: its label, else its model or its name.
pub fn name(b: &Block) -> String {
    let short = Path::new(&b.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let known = if b.label.is_empty() { &b.model } else { &b.label };
    if known.is_empty() { short } else { format!("{known} ({short})") }
}

/// Every place where something is mounted, for the heading of a drive.
pub fn places(all: &[Block]) -> BTreeMap<String, String> {
    all.iter().flat_map(Block::all).flat_map(|b| b.places.iter().map(|place| (place.clone(), b.path.clone()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use std::sync::{Arc, Mutex};

    pub const LSBLK: &str = r#"{"blockdevices": [
      {"path":"/dev/loop0","type":"loop","size":4096,"fstype":null,"mountpoints":[null]},
      {"path":"/dev/zram0","type":"disk","size":8589934592,"fstype":null,"mountpoints":["[SWAP]"]},
      {"path":"/dev/nvme0n1","type":"disk","size":4000787030016,"model":"Example SSD","mountpoints":[null],"rm":false,"hotplug":false,"tran":"nvme","children":[
        {"path":"/dev/nvme0n1p1","type":"part","size":629145600,"fstype":"vfat","mountpoints":["/boot/efi"],"fsused":"20971520"},
        {"path":"/dev/nvme0n1p2","type":"part","size":4000000000000,"fstype":"btrfs","label":"fedora","mountpoints":["/home","/"],"fsused":1000000000000}]},
      {"path":"/dev/sda","type":"disk","size":64000000000,"vendor":"Sample  ","model":"Stick","mountpoints":[null],"rm":true,"hotplug":true,"tran":"usb","children":[
        {"path":"/dev/sda1","type":"part","size":32000000000,"fstype":"exfat","label":"PHOTOS","mountpoints":["/run/media/alex/PHOTOS"],"fsused":"1000000000"},
        {"path":"/dev/sda2","type":"part","size":32000000000,"fstype":"crypto_LUKS","mountpoints":[null],"children":[
           {"path":"/dev/mapper/luks-1","type":"crypt","size":31000000000,"fstype":"ext4","mountpoints":["/run/media/alex/secret"]}]},
        {"path":"/dev/sda3","type":"part","size":1000000,"fstype":"ext4","mountpoints":[null]}]}
    ]}"#;

    fn pc() -> (Home, Pc, Arc<Mutex<Vec<String>>>) {
        let home = Home::new();
        let asked = Arc::new(Mutex::new(vec![]));
        let log = asked.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            if cmd[0] == "lsblk" {
                // as an old one
                return Some(if cmd[5].contains("MOUNTPOINTS") { (0, LSBLK.to_string()) } else { (1, String::new()) });
            }
            if cmd[1] == "info" {
                let said =
                    if cmd[2] == "-b" { "x:\n    Drive:   '/org/freedesktop/UDisks2/drives/Stick'\n" } else { "x:\n    CanPowerOff:   true\n" };
                return Some((0, said.into()));
            }
            log.lock().unwrap().push(cmd.join(" "));
            Some((0, String::new()))
        });
        (home, pc, asked)
    }

    #[test]
    fn what_can_be_done_with_each() {
        let (_home, pc, _) = pc();
        let all = read(&pc).unwrap();
        assert_eq!(all.iter().map(|b| b.path.as_str()).collect::<Vec<_>>(), ["/dev/sda", "/dev/nvme0n1"]);
        let by_path = |path: &str| all.iter().flat_map(Block::all).find(|b| b.path == path).unwrap().clone();
        for (path, can) in [
            ("/dev/sda", vec![Can::TakeAway]),
            ("/dev/sda1", vec![Can::Unmount]),
            ("/dev/sda2", vec![]), // something in it is still mounted
            ("/dev/mapper/luks-1", vec![Can::Unmount]),
            ("/dev/sda3", vec![Can::Mount]),
            ("/dev/nvme0n1", vec![]),
            ("/dev/nvme0n1p1", vec![]),
            ("/dev/nvme0n1p2", vec![]),
        ] {
            assert_eq!(by_path(path).can(), can, "{path}");
        }
        let locked = Block { inside: vec![], ..by_path("/dev/sda2") };
        assert_eq!((locked.can(), words(&locked)), (vec![Can::Unlock], "Encrypted, locked, 29.8 GB".into()));
        let windows = Block { holds: "BitLocker".into(), ..locked.clone() };
        assert_eq!((windows.can(), words(&windows)), (vec![Can::Unlock], "Encrypted, locked, 29.8 GB".into()));
        let mut closed = by_path("/dev/sda2");
        closed.inside[0].places.clear();
        assert_eq!(closed.can(), [Can::Lock]);
        assert_eq!((name(&by_path("/dev/sda1")), name(&by_path("/dev/sda"))), ("PHOTOS (sda1)".into(), "Sample Stick (sda)".into()));
        assert_eq!(
            ["/dev/sda", "/dev/sda1", "/dev/nvme0n1"].map(|path| by_path(path).tested().map(String::from)),
            [Some("sda".into()), None, Some("nvme0n1".into())]
        );
        assert_eq!(words(&by_path("/dev/nvme0n1p2")), "btrfs, 931.3 GB of 3.6 TB in use");
    }

    /// As on RHEL 8.
    #[test]
    fn an_lsblk_that_knows_less() {
        let home = Home::new();
        let pc = home.pc.clone().answers(|cmd| {
            let old = !cmd[5].contains("PATH") && !cmd[5].contains("FSUSED") && !cmd[5].contains("MOUNTPOINTS");
            Some(if old { (0, LSBLK.replace("\"path\"", "\"name\"")) } else { (1, String::new()) })
        });
        assert_eq!(of(&pc, "/dev/sda1").label, "PHOTOS");
    }

    #[test]
    fn a_file_system_on_several_disks() {
        let home = Home::new();
        let pc = home.pc.clone().answers(|_| Some((0, LSBLK.replace("\"label\":\"fedora\"", "\"uuid\":\"ab-1\""))));
        assert_eq!(words(&of(&pc, "/dev/nvme0n1p2")), "btrfs, 931.3 GB of 3.6 TB in use");
        for disk in ["nvme0n1p2", "sdb"] {
            pc.put(&format!("/sys/fs/btrfs/ab-1/devices/{disk}/x"), "");
        }
        assert_eq!(words(&of(&pc, "/dev/nvme0n1p2")), "btrfs, 3.6 TB");
    }

    fn of(pc: &Pc, path: &str) -> Block {
        read(pc).unwrap().iter().flat_map(Block::all).find(|b| b.path == path).unwrap().clone()
    }

    /// The path is only a number that the next stick gets again.
    #[test]
    fn another_drive_in_its_place_is_left_alone() {
        let (_home, pc, asked) = pc();
        let old = Block { size: 5, ..of(&pc, "/dev/sda1") };
        let gone = Block { path: "/dev/sdz".into(), ..old.clone() };
        let jobs = |b: &Block| [mount(b.clone()), unmount(b.clone()), lock(b.clone()), unlock(b.clone(), "x".into()), take_away(b.clone())];
        for (b, words) in [(old, "Another drive is in its place now"), (gone, "It isn't there any more.")] {
            for job in jobs(&b) {
                let mut said: Vec<String> = vec![];
                assert_eq!(job(&pc, &mut said).code, ended::FAILED);
                assert!(said[0].starts_with(words), "{said:?}");
            }
        }
        assert!(asked.lock().unwrap().is_empty(), "{:?}", asked.lock().unwrap());
    }

    #[test]
    fn a_drive_goes_in_the_right_order() {
        let (_home, pc, asked) = pc();
        let mut said: Vec<String> = vec![];
        assert_eq!(take_away(of(&pc, "/dev/sda"))(&pc, &mut said).code, ended::DONE);
        assert_eq!(
            *asked.lock().unwrap(),
            [
                "udisksctl unmount -b /dev/mapper/luks-1",
                "udisksctl lock -b /dev/sda2",
                "udisksctl unmount -b /dev/sda1",
                "udisksctl power-off -b /dev/sda"
            ]
        );
        assert_eq!(said, ["You can unplug it now."]);
        assert_eq!(take_away(of(&pc, "/dev/nvme0n1"))(&pc, &mut said).code, ended::FAILED);
        assert_eq!(asked.lock().unwrap().len(), 4);
    }

    /// What lsblk doesn't show as mounted can still be at work.
    #[test]
    fn a_drive_that_something_works_with_stays() {
        let disk = |rest: &str| {
            let home = Home::new();
            let text = format!(
                r#"{{"blockdevices": [{{"path":"/dev/sdb","type":"disk","size":64000,"hotplug":true,"tran":"usb","mountpoints":[null],{rest}}}]}}"#
            );
            home.pc.put("/sys/fs/btrfs/11-22/devices/sdb", "");
            let pc = home.pc.clone().answers(move |cmd| (cmd[0] == "lsblk").then(|| (0, text.clone())));
            (home, read(&pc).unwrap().remove(0))
        };
        let member = |holds: &str, inside: &str| {
            format!(
                r#""children":[{{"path":"/dev/sdb1","type":"part","size":6400,"fstype":"{holds}","uuid":"11-22","mountpoints":[null],"children":[{inside}]}}]"#
            )
        };
        let inside = r#"{"path":"/dev/md0","type":"raid1","size":6400,"fstype":"ext4","mountpoints":[null]}"#;
        for (holds, inside, free) in [
            ("ext4", "", true),
            ("btrfs", "", false),
            ("zfs_member", "", false),
            ("linux_raid_member", inside, false),
            ("linux_raid_member", "", true),
            ("LVM2_member", inside, false),
        ] {
            let (_home, b) = disk(&member(holds, inside));
            assert_eq!(b.can().contains(&Can::TakeAway), free, "{holds}");
        }
        let (_home, b) = disk(r#""fstype":"btrfs","uuid":"33-44""#); // not mounted anywhere
        assert_eq!(b.can(), [Can::Mount, Can::TakeAway]);
    }

    #[test]
    fn a_drive_that_isnt_turned_off() {
        let end = |can: &'static str| {
            let home = Home::new();
            let pc = home.pc.clone().answers(move |cmd| {
                Some(match cmd {
                    ["lsblk", ..] => (0, LSBLK.into()),
                    ["udisksctl", "info", "-b", _] => (0, "/x:\n    Drive:   '/org/freedesktop/UDisks2/drives/Reader'\n".into()),
                    ["udisksctl", "info", "-p", "drives/Reader"] => (0, format!("/x:\n    CanPowerOff:     {can}\n")),
                    ["udisksctl", "power-off", ..] => (1, String::new()),
                    _ => (0, String::new()),
                })
            });
            let mut said: Vec<String> = vec![];
            (take_away(of(&pc, "/dev/sda"))(&pc, &mut said).code, said.join(" "))
        };
        let (code, said) = end("false");
        assert!(code == ended::DONE && said.contains("You can take it out now"), "{said}");
        for can in ["true", "nobody knows"] {
            let (code, said) = end(can);
            assert!(code == ended::FAILED && said.contains("Don't take it out yet"), "{said}");
        }
    }

    #[test]
    fn tables_and_raids() {
        let (_home, pc, _) = pc();
        pc.put("/dev/disk/by-uuid/11-22", "");
        pc.put("/etc/fstab", "# x\nUUID=11-22 / btrfs defaults 0 0\nUUID=99 /data\\040two ext4 defaults 0 2\nUUID=98 /x ext4 nofail 0 2\nbad\n");
        pc.put("/etc/crypttab", "home UUID=11-22 none discard\n");
        let rows = table(&pc);
        let short: Vec<_> = rows.iter().map(|r| (r.place.as_str(), r.gone)).collect();
        assert_eq!(short, [("/", false), ("/data two", true), ("/x", false), ("/dev/mapper/home", false)]);
        assert_eq!(rows[3].how, "unlocked at the start, discard");
        pc.put(
            "/proc/mdstat",
            "Personalities : [raid1]\nmd0 : active raid1 sdb1[1] sda1[0]\n      976630464 blocks super 1.2 [2/2] [UU]\n\nmd1 : active raid1 sdc1[0]\n      1000 blocks [2/1] [U_]\n\nunused devices: <none>\n",
        );
        let found = || raids(&pc).into_iter().map(|r| (r.name, r.state)).collect::<Vec<_>>();
        assert_eq!(found(), [("md0".into(), RaidState::Whole), ("md1".into(), RaidState::Lacks)]);
        // the RAID of a mainboard has a frame that is never active, and md3 didn't start
        pc.put(
            "/proc/mdstat",
            "md126 : active raid1 sda[1] sdb[0]\n      1000 blocks super external:/md127/0 [2/2] [UU]\n\nmd127 : inactive sdb[1](S) sda[0](S)\n      \
             6306 blocks super external:imsm\n\nmd3 : inactive sdc[0](S)\n      1000 blocks super 1.2\n",
        );
        assert_eq!(found(), [("md126".into(), RaidState::Whole), ("md3".into(), RaidState::Stopped)]);
        let said = ["@@ lvm", "VG", "@@ crypt", "", "@@ crypt home", "  type: LUKS2"].map(String::from);
        assert_eq!(rest(&said).iter().map(|(t, b)| (t.as_str(), b.len())).collect::<Vec<_>>(), [("lvm", 1), ("crypt home", 1)]);
    }
}
