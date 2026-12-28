// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Writing the image of a Linux system to a USB stick. The admin helper does it, and has the last word about the drive. Here the image is looked at
//! first, because most wrong ones can be told from their first bytes.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use crew_base::base64;
use crew_base::stick::{self, No, Stick};

use crate::cleanup::shown;
use crate::copies::{self, Place};
use crate::drives::{self, Block};
use crate::pc::{Pc, Stopper};
use crate::step::Fix;
use crate::text::{human, reason};
use crate::{files, keep, saves, tr};

/// The action of the admin helper.
pub const WRITE: &str = "write-stick";
/// Hardly any stick is larger than this many bytes, but drives with somebody's files are.
const LARGE: u64 = 300 << 30;

// ---------- the image ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub path: PathBuf,
    pub size: u64,
}

impl Image {
    pub fn name(&self) -> String {
        crate::text::printable(&self.path.file_name().unwrap_or_default().to_string_lossy(), 100)
    }
}

/// The error says why this file can't be written to a stick.
pub fn image(path: &Path) -> Result<Image, String> {
    let failed = |why: std::io::Error| tr!("The file can't be read: {strerror}.", strerror = reason(&why));
    if path.to_str().is_none() {
        return Err(tr!("The name of this file or of its folder isn't valid text. Rename it first."));
    }
    let about = fs::metadata(path).map_err(failed)?;
    if !about.is_file() {
        return Err(tr!("That isn't a file."));
    }
    let mut file = File::open(path).map_err(failed)?;
    let mut start = [0; 520];
    let mut read = 0;
    while read < start.len() {
        match file.read(&mut start[read..]).map_err(failed)? {
            0 => break,
            n => read += n,
        }
    }
    let packed: [&[u8]; 5] = [b"\xfd7zXZ\0", b"\x1f\x8b", b"\x28\xb5\x2f\xfd", b"BZh", b"PK\x03\x04"];
    if packed.iter().any(|sign| start.starts_with(sign)) {
        return Err(tr!("This file is packed. Unpack it first, and then choose the image that comes out of it."));
    }
    // a PC starts from a stick with one of these at its beginning
    let starts = start[510..512] == [0x55, 0xaa] || &start[512..520] == b"EFI PART";
    let mut disc = [0; 5];
    let is_disc = file.read_exact_at(&mut disc, 0x8001).is_ok() && &disc == b"CD001";
    match (starts, is_disc) {
        (true, _) if about.len() % 512 == 0 => Ok(Image { path: path.into(), size: about.len() }),
        (true, _) => Err(tr!("The end of this image is missing. Maybe it is still being downloaded, or the download broke off.")),
        (false, true) => Err(tr!(
            "This image is made for DVDs: copied to a stick as it is, no PC would start from it. That is also so for Windows, which has a tool of its own for this, the Media Creation Tool."
        )),
        (false, false) => Err(tr!("That isn't the image of a drive that a PC can start from.")),
    }
}

// ---------- the drives --------------------------------------------------------------------

/// One that is plugged in.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub stick: Stick,
    /// What is on it, a line for each part.
    pub holds: Vec<String>,
    /// What to know before it is erased.
    pub cautions: Vec<String>,
    /// Why it can't be chosen. "" when it can.
    pub no: String,
}

impl Row {
    /// "SanDisk Ultra (sdb)"
    pub fn name(&self) -> String {
        if self.stick.about.is_empty() { self.stick.name.clone() } else { format!("{} ({})", self.stick.about, self.stick.name) }
    }
}

fn why(pc: &Pc, stick: &Stick) -> String {
    match &stick.no {
        None => String::new(),
        Some(No::ReadOnly) => tr!("Nothing can be written to it. Some have a switch for that."),
        Some(No::Used(place)) => tr!("The system uses it, at {place}.", place = shown(pc, place)),
        Some(No::Swap) => tr!("The system uses it as swap space."),
        Some(No::Held(what)) => tr!("Something on it is at work: {what}. If it is encrypted, lock it first.", what),
        Some(No::AtStart(file)) => tr!("It belongs to this PC: {file} names it, for each start.", file),
    }
}

pub fn read(pc: &Pc) -> Vec<Row> {
    let sticks = stick::all(pc);
    if sticks.is_empty() {
        return vec![];
    }
    let (blocks, guard) = (drives::read(pc).unwrap_or_default(), keep::guard(pc));
    let backups = copies::load(pc).unwrap_or_default();
    let row = |stick: Stick| {
        let block = blocks.iter().find(|b| b.path == format!("/dev/{}", stick.name));
        let parts: Vec<&Block> = block.map(|b| b.all().into_iter().filter(|one| one.inside.is_empty()).collect()).unwrap_or_default();
        let empty = |b: &&Block| b.kind == "disk" && b.holds.is_empty();
        let mut holds: Vec<String> = parts.into_iter().filter(|b| !empty(b)).map(|b| format!("{}: {}", drives::name(b), drives::words(b))).collect();
        if holds.is_empty() {
            let is_part = |entry: &PathBuf| entry.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&stick.name));
            let parts = pc.list(format!("/sys/block/{}", stick.name)).iter().any(is_part);
            let known = block.is_some() && !parts && stick.places.is_empty();
            holds.push(if known { tr!("Nothing that this PC can read.") } else { tr!("It couldn't be found out what is on it.") });
        }
        let on_it = |path: &Path| stick.places.iter().any(|place| pc.shown(&files::real_path(path)).starts_with(place));
        let could = |path: &Path| stick::is_away(pc, &pc.shown(path)) && stick.could_have(pc, &pc.shown(path));
        let mut cautions = vec![];
        for backup in &backups {
            match &backup.to {
                Place::Folder(to) if on_it(to) => cautions.push(tr!("Your backup \"{name}\" is on it.", name = backup.name)),
                Place::Folder(to) if could(to) => {
                    cautions.push(tr!("Not all of it is mounted now. Your backup \"{name}\" could be on it.", name = backup.name))
                }
                _ => {}
            }
        }
        match saves::place(pc) {
            Some(place) if on_it(&place) => cautions.push(tr!("The copies of your game saves are on it.")),
            Some(place) if could(&place) => cautions.push(tr!("Not all of it is mounted now. The copies of your game saves could be on it.")),
            _ => {}
        }
        if stick.size > LARGE {
            cautions.push(tr!("With {size}, it is larger than most sticks. Is it a drive with your files?", size = human(stick.size)));
        }
        let mut no = why(pc, &stick);
        match &guard {
            _ if !no.is_empty() => {}
            Ok(guard) if stick.places.iter().any(|place| guard.near(&pc.path(place))) => {
                no = tr!("It is on your never-touch list, or a folder on it is.")
            }
            Ok(guard) if guard.paths.iter().any(|path| could(path)) => {
                no = tr!("A folder on your never-touch list isn't there now, and could be on this drive. Mount it first, so that the app can look.")
            }
            Err(error) => no = error.to_string(),
            Ok(_) => {}
        }
        Row { stick, holds, cautions, no }
    };
    let mut rows: Vec<Row> = sticks.into_iter().map(row).collect();
    rows.sort_by_key(|row| (!row.no.is_empty(), row.stick.size));
    rows
}

// ---------- the step ----------------------------------------------------------------------

/// The error says why this image can't go on this drive.
pub fn write(pc: &Pc, image: &Image, row: &Row) -> Result<Fix, String> {
    if !row.no.is_empty() {
        return Err(row.no.clone());
    }
    if image.size > row.stick.size {
        return Err(tr!("The image has {image}, and the drive only {drive}.", image = human(image.size), drive = human(row.stick.size)));
    }
    if row.stick.places.iter().any(|place| pc.shown(&files::real_path(&image.path)).starts_with(place)) {
        return Err(tr!("The image is on this drive itself. Copy it to another one first."));
    }
    let path = base64::encode(image.path.to_str().unwrap_or_default().as_bytes());
    let id = format!("{WRITE} {} {} {} {path}", row.stick.name, row.stick.mark, image.size);
    let mut lost =
        vec![tr!("The whole drive is erased, and nothing brings back what is on it now:"), format!("  {}, {}", row.name(), human(row.stick.size))];
    lost.extend(row.holds.iter().map(|line| format!("    {line}")));
    lost.extend(row.cautions.iter().cloned());
    let note = tr!(
        "The image has {size}. It is written with dd, then read back and compared, which takes some minutes. Leave the drive in until that is done.",
        size = human(image.size)
    );
    let title = tr!("Erase {drive} and write {image} to it", drive = row.name(), image = image.name());
    let stop = Some(Stopper::default());
    Ok(Fix { record: "tool".into(), group: String::new(), lost: lost.join("\n"), twice: true, stop, ..Fix::admin(id, title, note) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use crew_base::stick::made_up;

    fn iso(starts: bool, size: usize) -> Vec<u8> {
        let mut bytes = vec![0; size];
        bytes[0x8001..0x8006].copy_from_slice(b"CD001");
        if starts {
            bytes[510..512].copy_from_slice(&[0x55, 0xaa]);
        }
        bytes
    }

    fn with_stick(home: &Home, blocks: u64) {
        made_up::drive(&home.pc, "sda", "ata1", 9 << 20, 1);
        made_up::drive(&home.pc, "sdb", "usb1/1-4/1-4:1.0", blocks, 1);
        made_up::mounts(&home.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/OLD")]);
        fs::create_dir_all(home.pc.path("/run/media/alex/OLD")).unwrap();
    }

    #[test]
    fn what_can_be_written() {
        let home = Home::new();
        let of = |name: &str, bytes: Vec<u8>| image(&home.pc.put(&format!("/home/alex/{name}"), bytes));
        let good = of("fedora.iso", iso(true, 40_960)).unwrap();
        assert_eq!((good.size, good.name().as_str()), (40_960, "fedora.iso"));
        let mut gpt = vec![0; 1024];
        gpt[512..520].copy_from_slice(b"EFI PART");
        assert!(of("board.img", gpt).is_ok());
        for (name, bytes, part) in [
            ("windows.iso", iso(false, 40_960), "Media Creation Tool"),
            ("half.iso", iso(true, 40_961), "The end of this image is missing"),
            ("board.img.xz", b"\xfd7zXZ\0 and more".to_vec(), "Unpack it first"),
            ("letter.txt", b"Dear Alex".to_vec(), "isn't the image of a drive"),
            ("empty.iso", vec![], "isn't the image of a drive"),
        ] {
            let why = of(name, bytes).unwrap_err();
            assert!(why.contains(part), "{name}: {why}");
        }
        assert!(image(&home.pc.home).unwrap_err().contains("isn't a file"));
        assert!(image(&home.pc.path("/home/alex/none.iso")).unwrap_err().contains("can't be read"));
    }

    #[test]
    fn a_stick_with_what_is_on_it() {
        const LSBLK: &str = r#"{"blockdevices": [{"path":"/dev/sdb","type":"disk","size":30752000000,"tran":"usb","children":[
            {"path":"/dev/sdb1","type":"part","size":30750000000,"fstype":"vfat","label":"OLD","mountpoints":["/run/media/alex/OLD"],"fsused":"1073741824"}]}]}"#;
        let mut home = Home::new();
        home.pc = home.pc.clone().programs(&[("lsblk", 0, LSBLK)]);
        assert!(read(&home.pc).is_empty());
        with_stick(&home, 60_062_500);
        let rows = read(&home.pc);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].name().as_str(), rows[0].no.as_str(), rows[0].cautions.len()), ("SanDisk Ultra Fit (sdb)", "", 0));
        assert_eq!(rows[0].holds, ["OLD (sdb1): vfat, 1.0 GB of 28.6 GB in use"]);
        let new = LSBLK.split_once(r#","children""#).unwrap().0.to_string() + "}]}";
        // it is mounted, or has parts, and lsblk doesn't say so
        let holds = |pc: &Pc, code, said: &str| read(&pc.clone().programs(&[("lsblk", code, said)]))[0].holds.concat();
        assert_eq!(holds(&home.pc, 0, &new), "It couldn't be found out what is on it.");
        made_up::mounts(&home.pc, &[]);
        assert_eq!(holds(&home.pc, 0, &new), "It couldn't be found out what is on it.");
        fs::remove_dir_all(home.pc.path("/sys/block/sdb/sdb1")).unwrap();
        assert_eq!(holds(&home.pc, 1, ""), "It couldn't be found out what is on it.");
        assert_eq!(holds(&home.pc, 0, &new), "Nothing that this PC can read.");
        let good = image(&home.pc.put("/home/alex/my linux.iso", iso(true, 40_960))).unwrap();
        let fix = write(&home.pc, &good, &rows[0]).unwrap();
        assert!(fix.root && fix.twice && fix.stop.is_some() && !fix.free);
        assert_eq!(fix.title, "Erase SanDisk Ultra Fit (sdb) and write my linux.iso to it");
        assert!(fix.lost.contains("SanDisk Ultra Fit (sdb), 28.6 GB\n    OLD (sdb1): vfat"), "{}", fix.lost);
        let words: Vec<&str> = fix.id.split(' ').collect();
        assert_eq!((words[0], words[1], words[2], words[3], words.len()), (WRITE, "sdb", rows[0].stick.mark.as_str(), "40960", 5));
        assert_eq!(base64::decode(words[4]).unwrap(), good.path.to_str().unwrap().as_bytes());
        // something that has to stay, on a stick that isn't mounted
        made_up::drive(&home.pc, "sdb", "usb1/1-4/1-4:1.0", 60_062_500, 1);
        home.pc.put("/etc/passwd", "alex:x:1000:1000::/home/alex:/bin/sh\n");
        home.pc.put("/run/udev/data/b8:17", "E:ID_FS_LABEL=OLD\nE:ID_FS_TYPE=vfat\nE:ID_FS_USAGE=filesystem\n");
        saves::set_place(&home.pc, &home.pc.path("/run/media/alex/OLD")).unwrap();
        fs::rename(home.pc.path("/run/media/alex/OLD"), home.pc.path("/away")).unwrap();
        let row = || read(&home.pc).remove(0);
        assert!(row().no.is_empty() && row().cautions[0].contains("copies of your game saves could be on it"), "{:?}", row());
        keep::save(&home.pc, &[keep::folder(&home.pc.path("/run/media/alex/OLD/photos"))]).unwrap();
        assert!(row().no.contains("Mount it first"), "{:?}", row());
        assert!(write(&home.pc, &good, &row()).is_err());
        keep::save(&home.pc, &[keep::folder(&home.pc.path("/run/media/alex/NEW/photos"))]).unwrap();
        assert_eq!(row().no, "");
        // too large, and on the stick itself
        let large = Image { size: 1 << 40, ..good.clone() };
        assert!(write(&home.pc, &large, &rows[0]).unwrap_err().contains("the drive only 28.6 GB"));
        let inside = image(&home.pc.put("/run/media/alex/OLD/a.iso", iso(true, 40_960))).unwrap();
        assert!(write(&home.pc, &inside, &rows[0]).unwrap_err().contains("on this drive itself"));
    }

    #[test]
    fn what_is_dear_to_the_user() {
        let home = Home::new();
        with_stick(&home, 4 << 30); // 2 TB
        let place = home.pc.path("/run/media/alex/OLD/copies");
        fs::create_dir_all(&place).unwrap();
        saves::set_place(&home.pc, &place).unwrap();
        let row = read(&home.pc).remove(0);
        assert!(row.no.is_empty() && row.cautions.len() == 2, "{row:?}");
        let good = image(&home.pc.put("/home/alex/a.iso", iso(true, 40_960))).unwrap();
        let lost = write(&home.pc, &good, &row).unwrap().lost;
        assert!(lost.contains("copies of your game saves are on it") && lost.contains("larger than most sticks"), "{lost}");
        // on the never-touch list, or that can't be read
        let list = keep::file(&home.pc);
        keep::save(&home.pc, &[keep::folder(&place)]).unwrap();
        assert!(read(&home.pc)[0].no.contains("never-touch list"));
        fs::write(&list, "{broken").unwrap();
        let row = read(&home.pc).remove(0);
        assert!(!row.no.is_empty() && write(&home.pc, &good, &row).is_err());
        fs::remove_file(&list).unwrap();
        // the system is on it
        made_up::mounts(&home.pc, &[("8:17", "/dev/sdb1", "/")]);
        assert!(read(&home.pc)[0].no.contains("The system uses it, at /."));
    }
}
