// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What is mounted at each start of the PC. Only lines that the system can do without are changed, `crew_base::fstab` says which. A new line is
//! checked and tried out at once, and when it doesn't work, the file is again what it was before.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crew_base::disk::{self, COMES_AND_GOES, No};
use crew_base::files::{self, Mount};
use crew_base::fstab::{self, Change, FILE, Line, Wrong};
use crew_base::text::bytes_without_escapes;
use crew_base::{base64, ended, system};

use crate::goback;
use crate::helper::{CHANGED, Helper, Step, WRONG};
use crate::nft::{may_put, put_and_keep};
use crate::own::Own;
use crate::run::How;
use crate::sticks::group_of;

/// The folder below /var/lib/tux-crew for the files from before.
const KEPT: &str = "fstab";
const IN_USE: &str = "Nothing was changed: something still uses it. Close what is open on it, and try again.";
const GONE: &str = "Another program has changed the file meanwhile, so nothing was done. Rescan first.";

fn decoded(word: &str) -> Option<String> {
    base64::decode(word).and_then(|bytes| String::from_utf8(bytes).ok()).filter(|text| !text.contains(|c: char| c.is_control() && c != '\t'))
}

/// fstab add <drive> <its mark> <the line> <mine|-> | fstab change <old line> <the line> | fstab off|on|remove <the line>, all lines in base64
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    let before = fs::read(h.pc.path(FILE)).unwrap_or_default();
    let done = change_here(h, words);
    if done.is_ok() || done == Err(ended::PARTLY) {
        goback::disks_come_along(h, &before)?;
    }
    done
}

fn change_here(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["mount", "umount"])?;
    if h.pc.path(FILE).symlink_metadata().is_ok_and(|about| about.is_symlink()) {
        return h.end(ended::FAILED, format!("{FILE} is a link, so something else takes care of it, and nothing is written there."));
    }
    may_put(h, FILE)?;
    let Ok(text) = String::from_utf8(fs::read(h.pc.path(FILE)).unwrap_or_default()) else {
        return h.end(ended::FAILED, format!("{FILE} has letters in an old encoding, so nothing is written there."));
    };
    match *words {
        ["add", name, mark, line, mine @ ("mine" | "-")] => {
            let Some(new) = decoded(line).and_then(|line| fstab::read(&line).pop()) else { return h.unsupported() };
            fits(h, &new, None)?;
            is_on(h, name, mark, &new)?;
            let first = clear(h, &new)?;
            let freed = tells(h, first, free(h, name))? | first;
            tells(h, freed, put(h, &text, &fstab::with(&text, &new), &new))?;
            if mine == "mine" { own(h, &new.place) } else { Ok(()) }
        }
        ["change", old, line] => {
            let (Some(old), Some(new)) =
                (decoded(old).and_then(|old| known(h, &text, &old)), decoded(line).and_then(|line| fstab::read(&line).pop()))
            else {
                return h.end(CHANGED, GONE);
            };
            fits(h, &new, Some(&old))?;
            let Some(next) = fstab::changed(&text, &old.text, &Change::Into(&new)) else { return h.end(CHANGED, GONE) };
            let freed = Path::new(&new.place) != Path::new(&old.place) && clear(h, &new)?;
            let was_there = is_mounted(h, &old.place);
            clear(h, &old)?;
            let done = put(h, &text, &next, &new);
            if done.is_err() && old.on && was_there && !is_mounted(h, &old.place) {
                h.run(&["mount", &old.place]);
            }
            tells(h, freed || was_there && !is_mounted(h, &old.place), done)
        }
        ["on", line] => {
            let Some(old) = decoded(line).and_then(|line| known(h, &text, &line)) else { return h.end(CHANGED, GONE) };
            let Some(next) = fstab::changed(&text, &old.text, &Change::On) else { return h.end(CHANGED, GONE) };
            if fstab::read(&text).iter().any(|line| line.on && line.place == old.place) {
                return h.end(WRONG, "Refused: another line has the same folder.");
            }
            let freed = clear(h, &old)?;
            tells(h, freed, put(h, &text, &next, &old))
        }
        [how @ ("off" | "remove"), line] => {
            let Some(old) = decoded(line).and_then(|line| known(h, &text, &line)) else { return h.end(CHANGED, GONE) };
            let change = if how == "off" { Change::Off } else { Change::Remove };
            let Some(next) = fstab::changed(&text, &old.text, &change) else { return h.end(CHANGED, GONE) };
            write(h, &next)?;
            h.say(format!("{} isn't mounted at the start of the PC any more.", old.place));
            if is_mounted(h, &old.place) {
                h.say("It stays mounted until then.");
            }
            Ok(())
        }
        _ => h.unsupported(),
    }
}

/// Says that a drive isn't mounted any more, if nothing came of the step for which it had to go.
fn tells<T>(h: &Helper, freed: bool, done: Result<T, i32>) -> Result<T, i32> {
    if freed && done.is_err() {
        h.say("The drive isn't mounted any more. Mount it again on the page “Drives”.");
    }
    done
}

/// This line of the file, if it can be changed.
fn known(h: &Helper, text: &str, line: &str) -> Option<Line> {
    let all = fstab::read(text);
    all.iter().find(|one| one.text == line && fstab::is_extra(one, &all) && !fstab::has_a_key(&h.pc, one)).cloned()
}

fn fits(h: &Helper, new: &Line, old: Option<&Line>) -> Step {
    let why = match new.wrong(old) {
        None => {
            let others = fstab::of(&h.pc).into_iter().filter(|line| line.on && old.is_none_or(|old| old.text != line.text));
            return if others.into_iter().any(|line| line.place == new.place) {
                h.end(WRONG, "Refused: another line has the same folder.")
            } else {
                Ok(())
            };
        }
        Some(Wrong::Place) => "the folder must be one below /mnt, /media or /srv",
        Some(Wrong::What) => "the drive has to be named by its id",
        Some(Wrong::Kind) => "this kind of file system can't be mounted from here",
        Some(Wrong::Options) => "the options can't be written like this",
        Some(Wrong::Needed) => "without the option nofail, the PC wouldn't start when the drive isn't there",
    };
    h.end(WRONG, format!("Refused: {why}."))
}

/// Is it this drive, and does it have the id of the line?
fn is_on(h: &Helper, name: &str, mark: &str, new: &Line) -> Step {
    let there = disk::one(&h.pc, name).filter(|disk| disk.mark == mark);
    if let Some(no @ (No::Used(_) | No::Swap | No::Held(_) | No::Raid(_) | No::AtStart(_))) = there.as_ref().and_then(|disk| disk.no.as_ref()) {
        return h.end(WRONG, format!("Refused: {}.", crate::erase::why(no)));
    }
    let id = new.what.strip_prefix("UUID=").unwrap_or_default();
    let link = fs::read_link(h.pc.path("/dev/disk/by-uuid").join(id)).unwrap_or_default();
    // it only leads to one of several disks with the same file system. For all others it says which one gets mounted: a copy has the same id
    let is_on_several = || ["btrfs", "bcachefs"].contains(&new.kind.as_str()) && disk::id_of(&h.pc, name).eq_ignore_ascii_case(id);
    if there.is_some() && is_on_several() && disk::has_a_twin(&h.pc, name) {
        return h.end(WRONG, "Refused: another drive has the very same ids, as after a copy of all of it. Take one of the two out first.");
    }
    if there.is_some() && !id.is_empty() && (link.file_name().is_some_and(|one| one == name) || is_on_several()) {
        return Ok(());
    }
    h.end(CHANGED, "Another drive is in its place now, so nothing was changed. Rescan first.")
}

/// Unmounts it where a desktop has mounted it: the options of the first place would count for the second one, too. Says whether there was such a place.
fn free(h: &Helper, name: &str) -> Result<bool, i32> {
    let mut places = disk::one(&h.pc, name).map(|disk| disk.places).unwrap_or_default();
    places.retain(|place| COMES_AND_GOES.iter().any(|top| place.starts_with(top)));
    for place in &places {
        if !place.to_str().is_some_and(|place| h.run(&["umount", place])) {
            return h.end(ended::HELD, IN_USE);
        }
    }
    Ok(!places.is_empty())
}

/// Unmounts what the line is about, if it is in its place already, and says whether it was. Something else that is mounted there stays, and the step
/// ends.
fn clear(h: &Helper, line: &Line) -> Result<bool, i32> {
    let name = |path: &Path| files::real_path(&h.pc.path(path)).file_name().map(ToOwned::to_owned);
    let meant = disk::meant(&h.pc, &line.what).and_then(|path| Some(path.file_name()?.to_owned()));
    // another folder of the same drive
    let number = |path: &str| h.pc.path(path).metadata().ok().map(|about| (about.dev(), about.ino()));
    let is_same_folder = line.what.starts_with('/') && number(&line.what).is_some_and(|one| number(&line.place) == Some(one));
    let is_it = |mount: &Mount| mount.source == Path::new(&line.what) || is_same_folder || meant.is_some() && name(&mount.source) == meant;
    if files::mount_table(&h.pc).iter().any(|m| m.place == Path::new(&line.place) && !waits(m) && !is_it(m)) {
        return h.end(WRONG, "Refused: something else is mounted in that folder.");
    }
    let was_there = files::mount_table(&h.pc).iter().any(|m| m.place == Path::new(&line.place) && !waits(m));
    let_go(h, &line.place)?;
    Ok(was_there)
}

/// Nothing is mounted there yet: systemd does it when somebody looks into the folder.
fn waits(mount: &Mount) -> bool {
    mount.kind == "autofs"
}

/// Unmounts all that is mounted there, the last one first.
fn let_go(h: &Helper, place: &str) -> Step {
    for mount in files::mount_table(&h.pc).iter().rev().filter(|m| m.place == Path::new(place)) {
        let gone = if waits(mount) {
            let unit = h.ask(&["systemd-escape", "-p", "--suffix=automount", place]).text();
            !unit.trim().is_empty() && h.run(&["systemctl", "stop", unit.trim()])
        } else {
            h.run(&["umount", place])
        };
        if !gone {
            return h.end(ended::HELD, IN_USE);
        }
    }
    Ok(())
}

fn is_mounted(h: &Helper, place: &str) -> bool {
    files::mount_table(&h.pc).iter().any(|m| m.place == Path::new(place))
}

fn write(h: &Helper, text: &str) -> Step {
    put_and_keep(h, KEPT, FILE, 0o644, text.as_bytes())?;
    tell_systemd(h);
    Ok(())
}

fn tell_systemd(h: &Helper) {
    if system::has_systemd(&h.pc) {
        h.run(&["systemctl", "daemon-reload"]);
    }
}

/// Writes the text from before again.
fn write_back(h: &Helper, text: &str) -> bool {
    let (folder, name) = FILE.rsplit_once('/').unwrap_or_default();
    let mode = h.pc.path(FILE).metadata().map_or(0o644, |about| about.mode() & 0o777);
    let done = Own::open(&h.pc, folder).and_then(|folder| folder.put(name, mode, text)).is_ok();
    tell_systemd(h);
    done
}

/// Makes the folder if it isn't there. Says which one has to go again when nothing comes of it. mount goes through links, so none of the folders above
/// it may be one, or belong to somebody who could make one of it.
fn folder(h: &Helper, place: &str) -> Result<Option<String>, i32> {
    let parts: Vec<&str> = place.split('/').skip(1).collect();
    let mut made = None;
    let mut path = String::new();
    let mut now = Own::open(&h.pc, "/");
    for (n, part) in parts.iter().enumerate() {
        let Ok(folder) = &now else { break };
        if n + 1 == parts.len() && folder.has(part) {
            return match folder.is_empty(part) {
                Ok(true) => Ok(None),
                Ok(false) => h.end(WRONG, "Refused: that folder has something in it, which nobody could see any more."),
                Err(_) => h.end(WRONG, "Refused: what is at that place isn't a folder."),
            };
        }
        path += &format!("/{part}");
        if made.is_none() && !folder.has(part) {
            made = Some(path.clone());
        }
        now = folder.found_folder(part);
    }
    match now {
        Ok(_) => Ok(made),
        Err(_) => h.end(WRONG, "Refused: the folders above it have to belong to root alone, and none of them may be a link."),
    }
}

/// Takes back what `folder` made.
fn tidy(h: &Helper, place: &str, made: Option<&str>) {
    let Some(made) = made else { return };
    let mut path = Path::new(place);
    while fs::remove_dir(h.pc.path(path)).is_ok() && path != Path::new(made) {
        let Some(above) = path.parent() else { return };
        path = above;
    }
}

/// How many mistakes findmnt finds in this text. away: this drive isn't there, which doesn't count as one.
fn mistakes(h: &Helper, text: &str, away: Option<&str>) -> Option<(u32, Vec<String>)> {
    if !h.have("findmnt") {
        return None;
    }
    let folder = nix::unistd::mkdtemp(&h.pc.path("/run/tux-crew-fstab.XXXXXX")).ok()?;
    let file = folder.join("fstab");
    let shown = file.display().to_string();
    let said = fs::write(&file, text).ok().map(|()| h.ask_how(&["findmnt", "--verify", "--tab-file", &shown], How { join: true, ..How::default() }));
    let _ = fs::remove_file(&file);
    let _ = fs::remove_dir(&folder);
    let lines = said.filter(|said| !said.silent())?.lines();
    // "0 parse errors, 1 error, 2 warnings"
    let last = lines.iter().rfind(|line| line.contains(" parse error"));
    let count = last.map_or(0, |line| {
        let errors = line.split(',').filter(|part| part.contains("error"));
        errors.filter_map(|part| part.split_whitespace().next()?.parse::<u32>().ok()).sum()
    });
    // it leaves out the quotes that can stand around a label
    let bare = |what: &str| what.split_once('=').map_or(what.into(), |(key, value)| format!("{key}={}", value.trim_matches('"')));
    let missing = away.map(|what| format!("source: {}", bare(&String::from_utf8_lossy(&bytes_without_escapes(what.as_bytes())))));
    let is_missing = |line: &&String| line.trim().starts_with("[E] unreachable") && missing.as_ref().is_some_and(|what| line.trim().ends_with(what));
    let missing = lines.iter().filter(is_missing).count() as u32;
    Some((u32::saturating_sub(count, missing), lines))
}

/// Writes the new text, and mounts what the line says. When that doesn't work, all is as it was before.
fn put(h: &Helper, old: &str, new: &str, line: &Line) -> Step {
    let made = folder(h, &line.place)?;
    let tidy = |code: i32| {
        tidy(h, &line.place, made.as_deref());
        Err(code)
    };
    let is_there = disk::meant(&h.pc, &line.what).is_none_or(|path| h.pc.exists(path));
    let away = (!is_there && line.is_safe()).then_some(&*line.what);
    if let (Some((before, _)), Some((after, said))) = (mistakes(h, old, away), mistakes(h, new, away))
        && after > before
    {
        h.out.lines(said);
        h.say("Nothing was changed: with this line, the file would have a mistake.");
        return tidy(ended::FAILED);
    }
    if let Err(code) = write(h, new) {
        return tidy(code);
    }
    if away.is_some() {
        h.say("The drive isn't there now, so this couldn't be tried out. The PC starts without it, too.");
        return Ok(());
    }
    let ran = h.run(&["mount", &line.place]);
    if ran && (h.pc.made_up() || is_mounted(h, &line.place)) {
        if line.is_by_hand() {
            h.say(format!("{} is mounted now. With the option noauto, it isn't mounted at the start of the PC.", line.place));
            return Ok(());
        }
        h.say(format!("{} is mounted now, and at each start of the PC.", line.place));
        if line.is_safe() {
            h.say("When the drive isn't there, the PC starts without it.");
        }
        return Ok(());
    }
    if ran {
        h.run(&["umount", &line.place]); // it is somewhere, only not where the line says
    }
    if !write_back(h, old) {
        return h.end(ended::FAILED, format!("Needs you: {FILE} has a line that doesn't work, and it couldn't be taken out again."));
    }
    h.say(format!("It couldn't be mounted like this, so {FILE} is again as it was before."));
    tidy(ended::FAILED)
}

/// Gives the top folder of what is mounted there to the user who asked, if it still belongs to root.
fn own(h: &Helper, place: &str) -> Step {
    let path = h.pc.path(place);
    let Some(uid) = h.user else { return Ok(()) };
    if path.join("etc").is_dir() && path.join("usr").is_dir() {
        h.say("Another system is on this drive, so its top folder stays as it is. Only the administrator can write there.");
        return Ok(());
    }
    let is_roots = path.symlink_metadata().is_ok_and(|about| about.is_dir() && (about.uid() == 0 || h.pc.made_up()));
    if is_roots && !h.run(&["chown", "-h", &format!("{uid}:{}", group_of(h, uid)), place]) {
        return h.end(ended::PARTLY, "Needs you: its top folder still belongs to the administrator, so only the administrator can write there.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use crew_base::stick::made_up;

    const TEXT: &str = "# x\nUUID=1 / ext4 defaults 0 1\nUUID=2 /mnt/old ext4 defaults 0 2\n";
    const NEW: &str = "UUID=12-ab /mnt/Games ext4 nofail,x-systemd.device-timeout=10s 0 2";

    /// mounts: what the made-up mount does with "$1".
    fn bench(mounts: &str) -> Bench {
        let b = Bench::new();
        made_up::drive(&b.pc, "sdb", "ata2", 60_062_500, 1);
        b.pc.put(FILE, TEXT);
        for folder in ["mnt/old", "dev/disk/by-uuid", "var/lib"] {
            fs::create_dir_all(b.pc.path("/").join(folder)).unwrap();
        }
        b.pc.put("/dev/sdb1", "");
        b.link("/dev/disk/by-uuid/12-ab", "../../sdb1");
        b.program("mount", mounts);
        b.program("umount", "echo \"RAN umount $*\"");
        b.program("chown", "echo \"RAN chown $*\"");
        b.program("findmnt", "echo; echo '0 parse errors, 0 errors, 1 warning'");
        b
    }

    fn word(text: &str) -> String {
        base64::encode(text.as_bytes())
    }

    fn add(b: &Bench, line: &str, how: &str) -> String {
        format!("fstab add sdb1 {} {} {how}", disk::one(&b.pc, "sdb1").unwrap().mark, word(line))
    }

    #[test]
    fn a_new_line_is_tried_out_at_once() {
        let b = bench("echo \"RAN mount $*\"");
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/Games")]);
        let mut h = b.helper();
        assert_eq!(h.act(&add(&b, NEW, "-")), Ok(()));
        assert_eq!(b.pc.read(FILE).unwrap(), format!("{TEXT}{NEW}\n"));
        assert_eq!(
            b.said(),
            "RAN umount /run/media/alex/Games\nThe file as it was is kept: /var/lib/tux-crew/fstab/fstab\nRAN mount /mnt/Games\n/mnt/Games is mounted now, and at each start of the PC.\nWhen the drive isn't there, the PC starts without it.\n"
        );
        assert!(b.pc.path("/mnt/Games").is_dir());
        // the file from before is kept
        let kept = b.pc.list("/var/lib/tux-crew/fstab");
        assert_eq!((kept.len(), fs::read_to_string(&kept[0]).unwrap()), (1, TEXT.to_string()));
        assert_eq!(h.act(&add(&b, NEW, "-")), Err(WRONG));
        assert_eq!(b.said(), "Refused: another line has the same folder.\n");
    }

    #[test]
    fn what_cant_be_mounted_is_taken_out_again() {
        let b = bench("echo wrong fs type; exit 32");
        let mut h = b.helper();
        assert_eq!(h.act(&add(&b, &NEW.replace("Games", "a/b"), "-")), Err(ended::FAILED));
        assert!(b.said().ends_with("It couldn't be mounted like this, so /etc/fstab is again as it was before.\n"));
        assert_eq!((b.pc.read(FILE).unwrap().as_str(), b.pc.exists("/mnt/a"), b.pc.exists("/mnt/old")), (TEXT, false, true));
        // findmnt finds a mistake first
        let b = bench("echo never");
        b.program("findmnt", "while [ $# -gt 1 ]; do shift; done; case \"$(/bin/cat $1)\" in *Games*) echo '   [E] x'; n=1;; esac; echo \"0 parse errors, ${n:-0} errors, 1 warning\"; exit ${n:-0}");
        assert_eq!(b.helper().act(&add(&b, NEW, "-")), Err(ended::FAILED));
        assert!(b.said().contains("[E] x\n0 parse errors, 1 errors, 1 warning\nNothing was changed"));
        assert_eq!((b.pc.read(FILE).unwrap().as_str(), b.pc.exists("/mnt/Games")), (TEXT, false));
    }

    #[test]
    fn what_is_refused() {
        let b = bench("echo never");
        let mut h = b.helper();
        b.pc.put("/mnt/full/file", "x");
        fs::create_dir_all(b.pc.path("/home/alex")).unwrap();
        b.link("/srv", "home/alex");
        fs::create_dir_all(b.pc.path("/home/alex/there")).unwrap();
        b.pc.put("/mnt/file", "x");
        b.link("/mnt/link", "../home/alex/there");
        for (line, why) in [
            (NEW.replace("nofail,", ""), "without the option nofail"),
            (NEW.replace("/mnt/Games", "/etc/x"), "the folder must be one below"),
            (NEW.replace("/mnt/Games", "/mnt/old"), "another line has the same folder"),
            (NEW.replace("/mnt/Games", "/mnt/full"), "that folder has something in it"),
            (NEW.replace("/mnt/Games", "/srv/x"), "none of them may be a link"),
            // what is there already is looked at in the same way
            (NEW.replace("/mnt/Games", "/srv/there"), "none of them may be a link"),
            (NEW.replace("/mnt/Games", "/mnt/file"), "isn't a folder"),
            (NEW.replace("/mnt/Games", "/mnt/link"), "isn't a folder"),
            (NEW.replace("12-ab", "12-ac"), "Another drive is in its place"),
        ] {
            assert!(h.act(&add(&b, &line, "-")).is_err(), "{line}");
            let said = b.said();
            assert!(said.contains(why) && !said.contains("never"), "{line}: {said}");
        }
        assert!(h.act(&add(&b, NEW, "-").replace("sdb1", "sda1")).is_err());
        let system = word("UUID=1 / ext4 defaults 0 1");
        for line in
            [format!("fstab off {system}"), format!("fstab remove {system}"), format!("fstab change {system} {}", word(NEW)), "fstab x".into()]
        {
            assert!(h.act(&line).is_err(), "{line}");
        }
        assert_eq!(b.pc.read(FILE).unwrap(), TEXT);
        // something else takes care of the file
        fs::rename(b.pc.path(FILE), b.pc.path("/etc/other")).unwrap();
        b.link(FILE, "other");
        assert_eq!(h.act(&add(&b, NEW, "-")), Err(ended::FAILED));
        assert_eq!(b.pc.read("/etc/other").unwrap(), TEXT);
    }

    #[test]
    fn off_and_on_and_away() {
        let b = bench("echo \"RAN mount $*\"");
        let mut h = b.helper();
        let line = "UUID=2 /mnt/old ext4 defaults 0 2";
        assert_eq!(h.act(&format!("fstab off {}", word(line))), Ok(()));
        assert!(b.said().ends_with("\n/mnt/old isn't mounted at the start of the PC any more.\n"));
        let off = fstab::of(&b.pc).pop().unwrap();
        assert!(!off.on && off.text.ends_with(line));
        assert_eq!(h.act(&format!("fstab off {}", word(line))), Err(CHANGED));
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Ok(()));
        assert_eq!(b.pc.read(FILE).unwrap(), TEXT);
        let said = b.said();
        assert!(said.contains("Another program has changed the file"), "{said}");
        assert!(said.ends_with("RAN mount /mnt/old\n/mnt/old is mounted now, and at each start of the PC.\n"), "{said}");
        // it is still mounted when the line gets turned on again
        assert_eq!(h.act(&format!("fstab off {}", word(line))), Ok(()));
        b.link("/dev/disk/by-uuid/2", "../../sdb1");
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/mnt/old")]);
        b.pc.put("/mnt/old/photo", "x");
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Err(WRONG), "the made-up umount doesn't do it");
        let said = b.said();
        let end = "RAN umount /mnt/old\nRefused: that folder has something in it, which nobody could see any more.\nThe drive isn't mounted any more. Mount it again on the page “Drives”.\n";
        assert!(said.ends_with(end), "{said}");
        fs::remove_file(b.pc.path("/mnt/old/photo")).unwrap();
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Ok(()));
        assert!(b.said().contains("RAN umount /mnt/old\n"));
        // something else is mounted there
        assert_eq!(h.act(&format!("fstab off {}", word(line))), Ok(()));
        made_up::mounts(&b.pc, &[("8:18", "/dev/sdb2", "/mnt/old")]);
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Err(WRONG));
        assert!(b.said().ends_with("\nRefused: something else is mounted in that folder.\n"));
        made_up::mounts(&b.pc, &[]);
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Ok(()));
        b.said();
        // it is said that the drive isn't mounted any more, also when another folder is wanted and can't be had
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/mnt/old")]);
        b.pc.put("/mnt/full/x", "");
        let full = "UUID=2 /mnt/full ext4 nofail 0 2";
        assert_eq!(h.act(&format!("fstab change {} {}", word(line), word(full))), Err(WRONG));
        let said = b.said();
        assert!(said.contains("which nobody could see any more"), "{said}");
        made_up::mounts(&b.pc, &[]);
        // another folder, and more options
        let next = "UUID=2 /mnt/new ext4 nofail,ro 0 2";
        assert_eq!(h.act(&format!("fstab change {} {}", word(line), word(next))), Ok(()));
        assert_eq!(b.pc.read(FILE).unwrap(), TEXT.replace(line, next));
        assert_eq!(h.act(&format!("fstab remove {}", word(next))), Ok(()));
        assert_eq!(b.pc.read(FILE).unwrap(), "# x\nUUID=1 / ext4 defaults 0 1\n");
    }

    #[test]
    fn a_drive_that_isnt_there() {
        let b = bench("echo never");
        let mut h = b.helper();
        // written by another program, with tabs, and named by its label
        let line = "LABEL=Photos\t/mnt/photos\text4\tdefaults\t0 2";
        b.pc.put(FILE, format!("{TEXT}{line}\n"));
        let next = "LABEL=Photos /mnt/photos ext4 defaults,nofail 0 2";
        assert_eq!(h.act(&format!("fstab change {} {}", word(line), word(next))), Ok(()));
        let said = b.said();
        assert!(said.ends_with("The drive isn't there now, so this couldn't be tried out. The PC starts without it, too.\n"), "{said}");
        assert_eq!(b.pc.read(FILE).unwrap(), format!("{TEXT}{next}\n"));
        // it is there again, and mounted where the line says
        b.program("mount", "echo \"RAN mount $*\"");
        fs::create_dir_all(b.pc.path("/dev/disk/by-label")).unwrap();
        b.link("/dev/disk/by-label/Photos", "../../sdb1");
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/mnt/photos")]);
        assert_eq!(h.act(&format!("fstab off {}", word(next))), Ok(()));
        let off = fstab::of(&b.pc).pop().unwrap();
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Ok(()));
        assert!(b.said().contains("RAN umount /mnt/photos\nThe file"), "it is the same drive");
    }

    /// findmnt counts a drive that isn't there as a mistake, also with nofail.
    #[test]
    fn turned_on_while_the_drive_is_away() {
        let b = bench("echo never");
        let mut h = b.helper();
        let line = "LABEL=\"My\\040Disk\" /mnt/away ext4 defaults,nofail 0 2";
        let missing = "   [E] unreachable on boot required source: LABEL=My Disk";
        let finds = |more: &str| {
            let script = "while [ $# -gt 1 ]; do shift; done\nn=0; while read -r a; do case \"$a\" in LABEL=*) echo '@'; n=1;; esac; done <$1\n";
            b.program("findmnt", &format!("{}echo \"0 parse errors, $n errors, 1 warning\"", script.replace('@', &format!("{missing}{more}"))));
        };
        finds("");
        b.pc.put(FILE, format!("{TEXT}{line}\n"));
        assert_eq!(h.act(&format!("fstab off {}", word(line))), Ok(()));
        let off = fstab::of(&b.pc).pop().unwrap();
        b.said();
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Ok(()));
        assert!(b.said().ends_with("The drive isn't there now, so this couldn't be tried out. The PC starts without it, too.\n"));
        // any other mistake still counts
        assert_eq!(h.act(&format!("fstab off {}", word(line))), Ok(()));
        finds(" and more");
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Err(ended::FAILED));
    }

    /// systemd mounts it when somebody looks into the folder, and so it does while the folder is checked.
    #[test]
    fn one_that_is_mounted_when_it_is_used() {
        let b = bench("echo \"RAN mount $*\"");
        let mut h = b.helper();
        let line = "nas:/files /mnt/old nfs nofail,x-systemd.automount 0 0";
        b.pc.put(FILE, format!("{}{line}\n", TEXT.lines().take(2).map(|line| format!("{line}\n")).collect::<String>()));
        b.program("systemd-escape", "[ \"$*\" = '-p --suffix=automount /mnt/old' ] && echo mnt-old.automount");
        let table = b.pc.path("/proc/self/mountinfo");
        let root = "22 1 8:1 / / rw - ext4 /dev/sda1 rw";
        let waits = "40 22 0:45 / /mnt/old rw - autofs systemd-1 rw";
        let share = "41 40 0:46 / /mnt/old rw - nfs4 nas:/files rw";
        let mounts = |rows: &[&str]| drop(b.pc.put("/proc/self/mountinfo", rows.iter().map(|row| format!("{row}\n")).collect::<String>()));
        b.program("umount", &format!("echo \"RAN umount $*\"; printf '{root}\\n{waits}\\n' >'{}'", table.display()));
        b.program("systemctl", &format!("echo \"RAN systemctl $*\"; [ \"$1\" != stop ] || echo '{root}' >'{}'", table.display()));
        mounts(&[root, waits, share]);
        let next = "nas:/files /mnt/new nfs nofail,x-systemd.automount 0 0";
        assert_eq!(h.act(&format!("fstab change {} {}", word(line), word(next))), Ok(()), "{}", b.said());
        assert!(b.said().starts_with("RAN umount /mnt/old\nRAN systemctl stop mnt-old.automount\n"));
        b.pc.put(FILE, format!("{line}\n"));
        assert_eq!(h.act(&format!("fstab off {}", word(line))), Ok(()));
        mounts(&[root, waits, share]);
        b.said();
        let off = fstab::of(&b.pc).pop().unwrap();
        assert_eq!(h.act(&format!("fstab on {}", word(&off.text))), Ok(()), "{}", b.said());
        assert!(b.said().starts_with("RAN umount /mnt/old\nRAN systemctl stop mnt-old.automount\n"));
    }

    /// Each disk of such a file system has the same id, and only one of them has the link.
    #[test]
    fn a_file_system_on_several_disks() {
        let b = bench("echo \"RAN mount $*\"");
        made_up::drive(&b.pc, "sdc", "ata3", 60_062_500, 1);
        let mut h = b.helper();
        let on_sdc = |line: &str| format!("fstab add sdc1 {} {} -", disk::one(&b.pc, "sdc1").unwrap().mark, word(line));
        let btrfs = NEW.replace("ext4", "btrfs");
        assert_eq!(h.act(&on_sdc(&btrfs)), Err(CHANGED));
        b.pc.put("/run/udev/data/b8:33", "E:ID_FS_UUID=12-ab\n");
        // any other one is a copy, and the drive with the link would be mounted in its place
        assert_eq!(h.act(&on_sdc(NEW)), Err(CHANGED));
        assert_eq!(h.act(&on_sdc(&btrfs)), Ok(()), "{}", b.said());
        // they differ in the second id. In a copy of the whole drive, that one is the same, too
        b.pc.put(FILE, TEXT);
        for (sub, said) in [("a", Ok(())), ("b", Err(WRONG))] {
            b.pc.put("/run/udev/data/b8:17", format!("E:ID_FS_UUID=12-ab\nE:ID_FS_UUID_SUB={sub}\n"));
            b.pc.put("/run/udev/data/b8:33", "E:ID_FS_UUID=12-ab\nE:ID_FS_UUID_SUB=b\n");
            b.said();
            assert_eq!(h.act(&on_sdc(&btrfs)), said, "{}", b.said());
            b.pc.put(FILE, TEXT);
        }
        assert!(b.said().contains("another drive has the very same ids"));
    }

    /// As installers name what LVM and LUKS have made.
    #[test]
    fn a_drive_by_another_name() {
        let b = bench("echo \"RAN mount $*\"");
        let line = "/dev/mapper/vg-data /srv/data xfs defaults 0 0";
        b.pc.put(FILE, format!("{TEXT}{line}\n"));
        fs::create_dir_all(b.pc.path("/dev/mapper")).unwrap();
        b.link("/dev/mapper/vg-data", "../dm-1");
        b.pc.put("/dev/dm-1", "");
        let next = "/dev/mapper/vg-data /srv/data xfs defaults,nofail 0 0";
        assert_eq!(b.helper().act(&format!("fstab change {} {}", word(line), word(next))), Ok(()));
        let said = b.said();
        assert!(said.contains("RAN mount /srv/data\n") && !said.contains("isn't there now"), "{said}");
    }

    #[test]
    fn a_folder_right_below_the_top() {
        let b = bench("echo wrong fs type; exit 32");
        let (line, next) = ("UUID=12-ab /data ext4 defaults 0 2", "UUID=12-ab /data ext4 nofail 0 2");
        b.pc.put(FILE, format!("{TEXT}{line}\n"));
        let change = format!("fstab change {} {}", word(line), word(next));
        // it is made for the try, and goes again
        assert_eq!(b.helper().act(&change), Err(ended::FAILED));
        assert!(b.said().contains("wrong fs type") && !b.pc.exists("/data"));
        b.pc.put("/data/file", "x");
        assert_eq!(b.helper().act(&change), Err(WRONG));
        assert_eq!(b.said(), "Refused: that folder has something in it, which nobody could see any more.\n");
        // whoever has it: something gets mounted over it
        fs::remove_file(b.pc.path("/data/file")).unwrap();
        fs::set_permissions(b.pc.path("/data"), std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
        b.program("mount", "echo \"RAN mount $*\"");
        assert_eq!(b.helper().act(&change), Ok(()), "{}", b.said());
    }

    #[test]
    fn it_stays_mounted_when_nothing_comes_of_it() {
        let b = bench("echo never");
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/Games"), ("8:33", "/dev/sdc1", "/mnt/Games")]);
        fs::create_dir_all(b.pc.path("/mnt/Games")).unwrap();
        assert_eq!(b.helper().act(&add(&b, NEW, "-")), Err(WRONG));
        assert_eq!(b.said(), "Refused: something else is mounted in that folder.\n");
    }

    #[test]
    fn what_the_system_needs_is_refused() {
        let b = bench("echo never");
        let mut h = b.helper();
        // its line is there already, or another one lies on it
        b.pc.put(FILE, format!("{TEXT}{NEW}\n/mnt/old/home /home none bind 0 0\n"));
        assert_eq!(h.act(&add(&b, &NEW.replace("Games", "two"), "-")), Err(WRONG));
        assert_eq!(b.said(), "Refused: /etc/fstab names it, so it belongs to this PC.\n");
        assert_eq!(h.act(&format!("fstab off {}", word("UUID=2 /mnt/old ext4 defaults 0 2"))), Err(CHANGED));
        // letters that nobody can read
        fs::write(b.pc.path(FILE), b"UUID=1 / ext4\n# \xe4\n").unwrap();
        assert_eq!(h.act(&add(&b, NEW, "-")), Err(ended::FAILED));
        assert!(b.said().ends_with("in an old encoding, so nothing is written there.\n"));
    }

    #[test]
    fn the_top_folder_for_the_user() {
        let b = bench("echo \"RAN mount $*\"");
        let mut h = b.helper();
        h.user = Some(1000);
        assert_eq!(h.act(&add(&b, NEW, "mine")), Ok(()));
        assert!(b.said().contains("RAN chown -h 1000:"));
        // another system is on it
        let b = bench("");
        let top = b.pc.path("/mnt/Games");
        b.program("mount", &format!("/bin/mkdir -p '{0}/etc' '{0}/usr'", top.display()));
        let mut h = b.helper();
        h.user = Some(1000);
        assert_eq!(h.act(&add(&b, NEW, "mine")), Ok(()));
        let said = b.said();
        assert!(said.contains("Another system is on this drive") && !said.contains("chown"), "{said}");
    }
}
