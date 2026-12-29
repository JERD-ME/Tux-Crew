// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Setting up a drive with a password, which erases it, and changing the passwords of one that has some. cryptsetup does the work, as LUKS 2.

use crew_base::base64;
use crew_base::disk;
use crew_base::secret::Secret;

use crate::drives::{self, Block};
use crate::erase;
use crate::pc::Pc;
use crate::step::Fix;
use crate::tr;

/// With fewer letters, a PC can try all passwords.
const SHORTEST: usize = 8;
/// cryptsetup takes no longer one.
const LONGEST: usize = 512;

/// The new password of a drive, typed twice. Err: why it can't be that.
pub fn agreed(password: &Secret, again: &Secret) -> Result<(), String> {
    match () {
        () if password.is_empty() => Err(tr!("Type the password first.")),
        () if password != again => Err(tr!("The two passwords aren't the same.")),
        () if password.bare().chars().count() < SHORTEST => {
            Err(tr!("Take at least {n} letters or numbers. Some words in a row are good.", n = SHORTEST))
        }
        () if password.bare().len() > LONGEST || password.bare().contains(char::is_control) => {
            Err(tr!("This password can't be used. Take a shorter one."))
        }
        () => Ok(()),
    }
}

/// Why this one can't be set up with a password, as far as that can be said at once.
pub fn refused(pc: &Pc, block: &Block) -> Option<String> {
    let disk = disk::one(pc, block.plain()?)?;
    let why = drives::why_not(pc, disk.no.as_ref()?);
    let of_system = matches!(disk.no, Some(disk::No::Used(_) | disk::No::Swap));
    let more = tr!("A drive can't be encrypted while the system runs from it. That is chosen when Linux is installed.");
    Some(if of_system { format!("{why} {more}") } else { why })
}

/// kind: the file system. label: the name of the drive, or "".
pub fn set_up(pc: &Pc, block: &Block, kind: &str, label: &str, password: &Secret) -> Result<Fix, String> {
    let (_, target) = erase::still(pc, block)?;
    let label = label.trim();
    if let Some(why) = erase::wrong_name(kind, label) {
        return Err(why);
    }
    if label.len() > disk::LONGEST_LOCKED {
        return Err(erase::too_long(kind, disk::LONGEST_LOCKED));
    }
    if target.disk.size < disk::SMALLEST {
        return Err(tr!("{name} is too small for that.", name = target.name));
    }
    let called = if label.is_empty() { "-".into() } else { base64::encode(label.as_bytes()) };
    let mut note = vec![
        tr!("The drive gets a password (LUKS 2) and an empty file system of the kind {kind}.", kind),
        tr!(
            "After that, open it with “Unlock” and “Mount” here, or with a click in the file manager. Other Linux PCs can open it, too. Windows can't."
        ),
        tr!("Without the password, nobody can bring back its files. No program can help then, and this one doesn't keep the password."),
    ];
    if !label.is_empty() {
        note.push(tr!("Its name can be read without the password."));
    }
    let action = format!("encrypt {} {kind} {} {}", target.words(), called, password.word());
    Ok(erase::step(action, tr!("Encrypt {name}", name = target.name), note.join("\n"), &[&target]))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Change,
    /// One more, for somebody else or as a reserve.
    Add,
    Remove,
}

/// first: one that opens the drive. With `Remove`, the one that goes. second: the new one. With `Remove`, one that stays.
pub fn password(pc: &Pc, block: &Block, how: How, first: &Secret, second: &Secret) -> Result<Fix, String> {
    let name = block.plain().unwrap_or_default();
    let disk = disk::one(pc, name).ok_or_else(|| tr!("It isn't there any more."))?;
    let now = drives::read(pc).unwrap_or_default();
    if !now.iter().flat_map(Block::all).any(|now| now.path == block.path && drives::is_same(now, block)) {
        return Err(drives::other());
    }
    if first.is_empty() || second.is_empty() {
        return Err(tr!("Type both passwords first."));
    }
    if first == second {
        return Err(tr!("Both passwords are the same."));
    }
    let label = drives::name(block);
    let (word, title, note) = match how {
        How::Change => (
            "change",
            tr!("Change the password of {name}", name = label),
            tr!("The old password doesn't open the drive after that. Its files stay as they are."),
        ),
        How::Add => (
            "add",
            tr!("Add a password to {name}", name = label),
            tr!("After that, each of the passwords opens the drive. Its files stay as they are."),
        ),
        How::Remove => (
            "remove",
            tr!("Remove a password of {name}", name = label),
            tr!("That password doesn't open the drive after that. It is only removed when the other one opens the drive."),
        ),
    };
    let action = format!("drive-password {word} {name} {} {} {}", disk.mark, first.word(), second.word());
    Ok(Fix { record: "tool".into(), group: String::new(), ..Fix::admin(action, title, note) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use crew_base::stick::made_up;

    const LSBLK: &str = r#"{"blockdevices": [
        {"path":"/dev/sda","type":"disk","size":2000000000000,"children":[{"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"ext4","mountpoints":["/"]}]},
        {"path":"/dev/sdb","type":"disk","size":30752000000,"model":"Example Disk","children":[
          {"path":"/dev/sdb1","type":"part","size":30750000000,"fstype":"crypto_LUKS","uuid":"11-22"}]}]}"#;

    fn pc() -> (Home, Pc, Vec<Block>) {
        let home = Home::new();
        made_up::drive(&home.pc, "sda", "ata1", 3_906_250_000, 1);
        made_up::drive(&home.pc, "sdb", "usb1/1-4/1-4:1.0", 60_062_500, 1);
        made_up::mounts(&home.pc, &[]);
        let pc = home.pc.clone().answers(|cmd| (cmd[0] == "lsblk").then(|| (0, LSBLK.into())));
        let all = drives::read(&pc).unwrap().iter().flat_map(Block::all).cloned().collect();
        (home, pc, all)
    }

    #[test]
    fn a_new_password() {
        let agreed = |one: &str, two: &str| agreed(&Secret::new(one), &Secret::new(two));
        assert_eq!(agreed("correct horse", "correct horse"), Ok(()));
        for (one, two, part) in [
            ("", "", "first"),
            ("correct horse", "correct house", "same"),
            ("short", "short", "at least 8"),
            ("a\nbcdefgh", "a\nbcdefgh", "can't be used"),
        ] {
            assert!(agreed(one, two).unwrap_err().contains(part), "{one}");
        }
    }

    #[test]
    fn a_drive_is_set_up() {
        let (_home, pc, all) = pc();
        let of = |path: &str| all.iter().find(|b| b.path == path).unwrap().clone();
        let words = Secret::new("correct horse");
        // a btrfs could have a longer name, but the locked drive around it can't
        let long = set_up(&pc, &all[2], "btrfs", &"a".repeat(48), &words).unwrap_err();
        assert_eq!(long, "The name is too long. With btrfs, it can have 47 letters.");
        let set_up = |block: &Block, label: &str| set_up(&pc, block, "ext4", label, &words);
        let fix = set_up(&of("/dev/sdb"), " Photos ").unwrap();
        let mark = disk::one(&pc, "sdb").unwrap().mark;
        assert_eq!(fix.id, format!("encrypt sdb {mark} ext4 {} {}", base64::encode(b"Photos"), base64::encode(b"correct horse")));
        assert!(fix.twice && fix.root && fix.lost.contains("Example Disk (sdb), 28.6 GB\n    sdb1: Encrypted, locked"), "{}", fix.lost);
        assert!(fix.note.contains("Its name can be read") && !fix.note.contains("correct") && !fix.title.contains("correct"));
        // the PC runs from it
        assert!(refused(&pc, &of("/dev/sda")).unwrap().starts_with("The system uses it, at /. A drive can't be encrypted while"));
        assert_eq!(refused(&pc, &of("/dev/sdb1")), None);
        assert_eq!(set_up(&of("/dev/sda1"), "").unwrap_err(), "The system uses it, at /.");
        let old = Block { size: 5, ..of("/dev/sdb") };
        assert!(set_up(&old, "").unwrap_err().starts_with("Another drive is in its place now"));
        assert!(set_up(&of("/dev/sdb"), "far too long a name").unwrap_err().contains("16 letters"));
        assert!(set_up(&of("/dev/sdb"), "-x").unwrap_err().contains("hyphen"));
        pc.put("/sys/block/sdb/size", "1000000\n");
        assert_eq!(set_up(&of("/dev/sdb"), "").unwrap_err(), "Example Disk (sdb) is too small for that.");
    }

    #[test]
    fn its_passwords() {
        let (_home, pc, all) = pc();
        let part = all.iter().find(|b| b.path == "/dev/sdb1").unwrap();
        let mark = disk::one(&pc, "sdb1").unwrap().mark;
        let [one, two, none] = ["one", "two", ""].map(Secret::new);
        for (how, word) in [(How::Change, "change"), (How::Add, "add"), (How::Remove, "remove")] {
            let id = format!("drive-password {word} sdb1 {mark} {} {}", base64::encode(b"one"), base64::encode(b"two"));
            assert_eq!(password(&pc, part, how, &one, &two).unwrap().id, id);
        }
        assert_eq!(password(&pc, part, How::Change, &one, &one).unwrap_err(), "Both passwords are the same.");
        assert_eq!(password(&pc, part, How::Remove, &one, &none).unwrap_err(), "Type both passwords first.");
    }
}
