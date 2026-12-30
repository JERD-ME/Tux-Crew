// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Sets up an encrypted drive with cryptsetup, which erases what is on it, and changes the passwords of one that is there. The passwords go in over a
//! pipe: everybody can see the words of a command.

use crew_base::secret::Secret;
use crew_base::{base64, disk, ended};

use crate::erase::{LUKS, can_make, emptied, make, parted, settle};
use crate::helper::{CHANGED, Helper, Step, WRONG};
use crate::run::{How, Said};

/// Working out the key from the password takes a while on purpose, and longer on a slow PC.
const PATIENCE: f64 = 300.0;

/// cryptsetup reads no longer one from a person, so one that is longer could never be typed.
fn password(word: &str) -> Option<Secret> {
    let good = |text: &str| (1..=512).contains(&text.len()) && !text.contains(['\n', '\0']);
    Secret::from_word(word).filter(|password| good(password.bare()))
}

/// What cryptsetup says, with this for it to read. It is never shown.
fn asked(h: &Helper, cmd: &[&str], input: &Secret) -> Said {
    let how = How { join: true, input: input.bare().as_bytes(), limit: PATIENCE, ..How::default() };
    let said = h.ask_how(&[&["cryptsetup"], cmd].concat(), how);
    h.shown(&said);
    said
}

/// encrypt <drive> <its mark> <file system> <name for it, in base64, or -> <password, in base64>
pub fn encrypt(h: &mut Helper, words: &[&str]) -> Step {
    let [name, mark, kind, label, secret] = *words else { return h.unsupported() };
    let label = if label == "-" { Some(String::new()) } else { base64::decode(label).and_then(|bytes| String::from_utf8(bytes).ok()) };
    let label = label.filter(|label| label.len() <= disk::LONGEST_LOCKED);
    let (Some(label), Some(secret)) = (label, password(secret)) else { return h.end(WRONG, "Refused: that can't be its name or its password.") };
    h.needs(&["cryptsetup", "sfdisk", "mount", "umount"])?;
    can_make(h, kind, &label)?;
    let disk = emptied(h, name, mark)?;
    if disk.size < disk::SMALLEST {
        return h.end(WRONG, "Refused: it is too small.");
    }
    let part = parted(h, &disk, LUKS)?;
    let path = format!("/dev/{part}");
    let mut cmd = vec!["luksFormat", "--type", "luks2", "--batch-mode", "--key-file=-"];
    if !label.is_empty() {
        cmd.extend(["--label", &label]);
    }
    cmd.push(&path);
    if !asked(h, &cmd, &secret).worked() {
        return h.end(ended::FAILED, "It isn't encrypted. What was on it before may be gone.");
    }
    settle(h);
    let open = format!("tux-crew-{part}");
    if !asked(h, &["open", "--type", "luks2", "--key-file=-", &path, &open], &secret).worked() {
        return h.end(ended::FAILED, "It is encrypted, but it couldn't be opened, so it has no file system yet.");
    }
    let made = make(h, &format!("/dev/mapper/{open}"), kind, &label);
    settle(h);
    let closed = h.run(&["cryptsetup", "close", &open]);
    if made.is_err() {
        return h.end(ended::FAILED, "It is encrypted, but it has no file system yet.");
    }
    if !closed {
        h.say("It is still open.");
    }
    h.say("The drive is encrypted now. Nobody can bring back its files without the password, so keep it safe.");
    Ok(())
}

/// drive-password <change|add|remove> <drive> <its mark> <password> <another password>, both in base64. With remove, the second one is one that stays.
pub fn drive_password(h: &mut Helper, words: &[&str]) -> Step {
    let [how @ ("change" | "add" | "remove"), name, mark, first, second] = *words else { return h.unsupported() };
    let (Some(first), Some(second)) = (password(first), password(second)) else { return h.end(WRONG, "Refused: that can't be a password.") };
    h.needs(&["cryptsetup"])?;
    if !disk::one(&h.pc, name).is_some_and(|disk| disk.mark == mark) {
        return h.end(CHANGED, "Another drive is in its place now, so nothing was changed. Rescan first.");
    }
    let path = format!("/dev/{name}");
    if !h.ask(&["cryptsetup", "isLuks", &path]).worked() {
        return h.end(WRONG, "Refused: that drive isn't encrypted with LUKS.");
    }
    if first == second {
        return h.end(WRONG, "Refused: both passwords are the same.");
    }
    if how == "remove" {
        // without this, the last way to the files could go
        let opens = |word: &Secret| asked(h, &["open", "--test-passphrase", "--key-file=-", &path], word).worked();
        let Some(nonsense) = crate::helper::secret(&h.pc) else { return h.end(ended::FAILED, "Nothing was changed: there are no random numbers.") };
        if opens(&Secret::new(&nonsense)) {
            // cryptsetup asks a TPM or a security key first, and doesn't look at the password then
            return h.end(ended::FAILED, "Nothing was changed: the drive opens on this PC without a password, such as with its TPM, so nobody can say whether the one that stays is right.");
        }
        if !opens(&second) {
            return h.end(ended::FAILED, "Nothing was changed: the password that stays doesn't open this drive.");
        }
        if !asked(h, &["luksRemoveKey", "--batch-mode", "--key-file=-", &path], &first).worked() {
            return h.end(ended::FAILED, "Nothing was changed: the password that should go doesn't open this drive.");
        }
        h.say("That password doesn't open the drive any more.");
        return Ok(());
    }
    let what = if how == "change" { "luksChangeKey" } else { "luksAddKey" };
    // some builds of cryptsetup have rules of their own for passwords, and refuse with the same number as for a wrong one
    let said = asked(h, &[what, "--batch-mode", "--force-password", &path], &Secret::new(&format!("{}\n{}\n", first.bare(), second.bare())));
    if !said.worked() {
        let why = if said.code == 2 { "Nothing was changed: the password doesn't open this drive." } else { "Nothing was changed." };
        return h.end(ended::FAILED, why);
    }
    h.say(if how == "change" { "The drive has the new password." } else { "Now both passwords open the drive." });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use crew_base::disk::No;
    use crew_base::stick::made_up;
    use std::fs;

    const PASS: &str = "correct horse ß";

    fn bench() -> Bench {
        let b = Bench::new();
        made_up::drive(&b.pc, "sda", "ata1", 60_062_500, 1);
        made_up::drive(&b.pc, "sdb", "ata2", 60_062_500, 2);
        b.pc.put("/dev/sdb", "");
        b.pc.put("/dev/sdb1", "");
        b.pc.put("/dev/urandom", "0123456789abcdef");
        b.program(
            "cryptsetup",
            "echo \"RAN cryptsetup $*\"; case \"$1\" in isLuks|close) ;; *) echo \"READ $(/bin/cat | /bin/tr '\\n' '|')\" >>$0.read;; esac",
        );
        // after that, the kernel has one large part instead of two
        let drive = b.pc.path("/sys/block/sdb");
        let table = "[ -e sdb2/partition ] && /bin/mv sdb2/partition sdb2/gone; echo 60060000 >sdb1/size";
        b.program("sfdisk", &format!("echo \"RAN sfdisk $*\"; echo \"READ $(/bin/cat | /bin/tr '\\n' '|')\"; cd '{}'; {table}", drive.display()));
        b.tells(&["mkfs.ext4", "mount", "umount"]);
        b
    }

    fn word(text: &str) -> String {
        base64::encode(text.as_bytes())
    }

    fn line(b: &Bench, name: &str) -> String {
        format!("encrypt {name} {} ext4 {} {}", disk::one(&b.pc, name).unwrap().mark, word("My files"), word(PASS))
    }

    fn read(b: &Bench) -> String {
        fs::read_to_string(b.bin().join("cryptsetup.read")).unwrap_or_default()
    }

    #[test]
    fn a_whole_drive() {
        let b = bench();
        made_up::mounts(&b.pc, &[("8:18", "/dev/sdb2", "/run/media/alex/A")]);
        b.program(
            "umount",
            &format!("echo \"RAN umount $*\"; echo '22 1 8:1 / / rw - ext4 /dev/sda1 rw' >{}", b.pc.path("/proc/self/mountinfo").display()),
        );
        assert_eq!(b.helper().act(&line(&b, "sdb")), Ok(()));
        let said = b.said();
        assert_eq!(
            said.lines().collect::<Vec<_>>(),
            [
                "RAN umount /run/media/alex/A",
                "RAN sfdisk --wipe always --wipe-partitions always /dev/sdb",
                "READ label: gpt|type=CA7D7CCB-63ED-4C53-861C-1742536059CC|",
                "RAN cryptsetup luksFormat --type luks2 --batch-mode --key-file=- --label My files /dev/sdb1",
                "RAN cryptsetup open --type luks2 --key-file=- /dev/sdb1 tux-crew-sdb1",
                "RAN mkfs.ext4 -F -q -L My files /dev/mapper/tux-crew-sdb1",
                "RAN cryptsetup close tux-crew-sdb1",
                "The drive is encrypted now. Nobody can bring back its files without the password, so keep it safe.",
            ]
        );
        assert_eq!(read(&b), format!("READ {PASS}\nREAD {PASS}\n"));
    }

    #[test]
    fn a_name_that_is_too_long_for_it() {
        let b = bench();
        b.tells(&["mkfs.btrfs"]);
        let mark = disk::one(&b.pc, "sdb").unwrap().mark;
        let line = format!("encrypt sdb {mark} btrfs {} {}", word(&"a".repeat(48)), word(PASS));
        assert_eq!(b.helper().act(&line), Err(WRONG));
        assert_eq!(b.said(), "Refused: that can't be its name or its password.\n");
    }

    #[test]
    fn the_old_table_isnt_used() {
        for (table, why) in
            [("echo 'The kernel still uses the old table.'", "Something still held the drive"), ("exit 1", "The drive didn't get its new table")]
        {
            let b = bench();
            b.program("sfdisk", table);
            assert_eq!(b.helper().act(&line(&b, "sdb")), Err(ended::FAILED));
            assert!(b.said().contains(why) && read(&b).is_empty());
        }
    }

    #[test]
    fn a_part_keeps_the_others() {
        let b = bench();
        assert_eq!(b.helper().act(&line(&b, "sdb1")), Ok(()));
        assert!(!b.said().contains("sfdisk"));
    }

    #[test]
    fn what_is_refused() {
        let b = bench();
        let mut h = b.helper();
        let good = line(&b, "sdb");
        for (line, why) in [
            (line(&b, "sda"), "the system uses it, at /"),
            (line(&b, "sda1"), "the system uses it, at /"),
            (good.replace("encrypt sdb", "encrypt sdb1"), "Another drive is in its place"),
            (good.replace("encrypt sdb", "encrypt sdz"), "there is no drive of that name"),
            (good.replace(" ext4 ", " ntfs "), "that isn't a kind of file system"),
            (good.replace(" ext4 ", " xfs "), "The program mkfs.xfs isn't there"),
            (good.replace(&word("My files"), &word("a name that is much too long")), "that name doesn't fit"),
            (good.replace(&word(PASS), &word("two\nlines")), "that can't be its name or its password"),
        ] {
            assert!(h.act(&line).is_err());
            let said = b.said();
            assert!(said.contains(why) && !said.contains("RAN"), "{why}: {said}");
        }
        b.pc.put("/etc/fstab", "/dev/sdb2 /data ext4 nofail\n");
        assert!(h.act(&good).is_err() && disk::one(&b.pc, "sdb").unwrap().no == Some(No::AtStart("/etc/fstab")));
        assert_eq!(b.said(), "Refused: /etc/fstab names it, so it belongs to this PC.\n");
    }

    #[test]
    fn a_step_that_fails_ends_it() {
        let b = bench();
        b.program("mkfs.ext4", "exit 1");
        assert_eq!(b.helper().act(&line(&b, "sdb")), Err(ended::FAILED));
        assert!(b.said().ends_with("RAN cryptsetup close tux-crew-sdb1\nIt is encrypted, but it has no file system yet.\n"));
        b.program("cryptsetup", "exit 1");
        assert_eq!(b.helper().act(&line(&b, "sdb")), Err(ended::FAILED));
        assert!(b.said().ends_with("It isn't encrypted. What was on it before may be gone.\n"));
    }

    #[test]
    fn passwords_of_one_that_is_there() {
        let b = bench();
        let mut h = b.helper();
        let act = |how: &str, first: &str, second: &str| {
            format!("drive-password {how} sda1 {} {} {}", disk::one(&b.pc, "sda1").unwrap().mark, word(first), word(second))
        };
        assert_eq!(h.act(&act("change", "old", "new")), Ok(()));
        assert!(b.said().ends_with("RAN cryptsetup luksChangeKey --batch-mode --force-password /dev/sda1\nThe drive has the new password.\n"));
        assert_eq!(h.act(&act("add", "old", "new")), Ok(()));
        let reads = "read -r a; echo \"READ $a\" >>$0.read; case \"$a\" in goes|stays) ;; *) exit 2;; esac";
        b.program("cryptsetup", &format!("echo \"RAN cryptsetup $*\"; [ \"$1\" = isLuks ] && exit; {reads}"));
        assert_eq!(h.act(&act("remove", "goes", "stays")), Ok(()));
        let read = read(&b);
        let read: Vec<&str> = read.lines().collect();
        // first a word that can't be right
        assert_eq!((read.len(), &read[..2], &read[3..]), (5, &["READ old|new|"; 2][..], &["READ stays", "READ goes"][..]));
        assert!(read[2].len() == 5 + 32);
        b.said();
        assert_eq!(h.act(&act("remove", "same", "same")), Err(WRONG));
        // the drive opens with the TPM of the PC, whatever the password is
        b.tells(&["cryptsetup"]);
        assert_eq!(h.act(&act("remove", "goes", "a typo")), Err(ended::FAILED));
        let said = b.said();
        assert!(!said.contains("luksRemoveKey") && said.contains("opens on this PC without a password"), "{said}");
        b.program("cryptsetup", "[ \"$1\" = isLuks ] || exit 2");
        for (how, why) in [("change", "the password doesn't open this drive"), ("remove", "the password that stays doesn't open this drive")] {
            b.said();
            assert_eq!(h.act(&act(how, "old", "new")), Err(ended::FAILED));
            assert!(b.said().contains(why));
        }
        b.program("cryptsetup", "exit 1");
        assert_eq!(h.act(&act("change", "old", "new")), Err(WRONG));
    }
}
