// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Traces and caches that belong to the system or to the admin account: a list first, and then only what was on it is deleted.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crew_base::{ended, files};

use crate::delete::{DAY, Folder, Found, Kind, Seen, Tally};
use crate::helper::{CHANGED, Helper, List, Step, WRONG};
use crate::in_use::InUse;
use crate::out::name_of;
use crate::pattern::path_fits;
use crew_base::sandboxes::is_snap;

/// What must stay. The patterns are for the whole path, and a * also stands for a /.
enum Stays {
    Path(&'static str),
    /// Big and small letters count as the same.
    AnyCase(&'static str),
    Name(&'static str),
}
use Stays::{AnyCase, Name, Path as InPath};

impl Stays {
    fn fits(&self, path: &Path) -> bool {
        let whole = path.as_os_str().as_bytes();
        match self {
            InPath(pattern) => path_fits(pattern, whole),
            AnyCase(pattern) => path_fits(pattern, &whole.to_ascii_lowercase()),
            Name(pattern) => path_fits(pattern, path.file_name().unwrap_or_default().as_bytes()),
        }
    }
}

/// Folders of which everything old can go.
struct Place {
    folders: &'static [&'static str],
    stays: &'static [Stays],
}

/// Files that programs come back to without keeping them open: display and Kerberos sign-ins, and the private folders of services. And work that a
/// program saved on its own because nobody has yet: in Blender, Audacity, vi and others.
const TEMPORARY: Place = Place {
    folders: &["/tmp", "/var/tmp"],
    stays: &[
        InPath("*/systemd-private-*"),
        InPath("*/snap-private-tmp*"),
        InPath("*/.X11-unix*"),
        InPath("*/.ICE-unix*"),
        InPath("*/.font-unix*"),
        InPath("*/.XIM-unix*"),
        InPath("*/.mount_*"),
        InPath("*/appimage_extracted_*"),
        InPath("*/.X*-lock"),
        InPath("*/ssh-*"),
        InPath("*/audacity-*"),
        AnyCase("*xauth*"),
        AnyCase("*autosave*"),
        AnyCase("*recover*"),
        AnyCase("*unsaved*"),
        Name("krb5cc*"),
        Name("*.blend"),
        Name("*.sw[a-p]"),
    ],
};

/// Nothing can make these again: files that rclone still has to upload, sign-ins, recordings, the editor's own record of your changes, environments
/// that were made with Poetry, the data of scripts for Deno, files that came over Bluetooth, the history of a shell, and work that a program saved on its own. The app has the same list for the user's own caches.
const ROOT_CACHES: Place = Place {
    folders: &["/root/.cache"],
    stays: &[
        InPath("*/rclone/vfs*"),
        InPath("*/rclone/bisync*"),
        InPath("*/huggingface/*token*"),
        InPath("*/huggingface/lerobot*"),
        InPath("*/lm-studio*"),
        InPath("*/LocalHistory*"),
        InPath("*/pypoetry/virtualenvs*"),
        InPath("*/ms-playwright/mcp-*"),
        InPath("*/ms-playwright/daemon*"),
        InPath("*/ms-playwright-mcp*"),
        InPath("*/chrome-devtools-mcp*"),
        InPath("*/deno/location_data*"),
        InPath("*/obexd*"),
        InPath("*/zsh/history*"),
        InPath("*/audacity*"),
        AnyCase("*autosav*"),
        AnyCase("*auto-sav*"),
        AnyCase("*recover*"),
        AnyCase("*unsaved*"),
        AnyCase("*emergency*sav*"),
        Name("*.sw[a-p]"),
    ],
};

impl Place {
    fn stays(&self, path: &Path) -> bool {
        self.stays.iter().any(|s| s.fits(path))
    }
}

const CRASHES: &[&str] = &["/var/crash", "/var/lib/systemd/coredump"];
/// Only caches that are rebuilt. Some folders in /var/cache are not really caches: debconf, for one, holds the answers you gave while installing
/// packages.
const VAR_CACHES: &[&str] = &["/var/cache/man", "/var/cache/fontconfig", "/var/cache/app-info", "/var/cache/swcatalog", "/var/cache/cups"];
/// Updates that are ready for the next restart can be in one of these. There is no network then to load them once more.
const PACKAGE_CACHES: &[&str] = &["/var/cache/PackageKit", "/var/cache/dnf", "/var/cache/libdnf5", "/var/cache/yum", "/var/cache/zypp"];
const HISTORY: &[&str] = &[
    "/root/.bash_history",
    "/root/.zsh_history",
    "/root/.history",
    "/root/.sh_history",
    "/root/.ash_history",
    "/root/.python_history",
    "/root/.local/share/fish/fish_history",
    "/root/.config/fish/fish_history",
];
const JOURNALS: [&str; 2] = ["/var/log/journal", "/run/log/journal"];

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

/// 5000 as "4.9KB", rounded up, as `numfmt --to=iec --suffix=B` does.
pub fn short(bytes: u64) -> String {
    let (mut unit, mut size) = (0, bytes as f64);
    let round = |size: f64| if size < 10.0 { (size * 10.0).ceil() / 10.0 } else { size.ceil() };
    while round(size) >= 1024.0 && unit < 6 {
        size /= 1024.0;
        unit += 1;
    }
    let size = round(size);
    match ["", "K", "M", "G", "T", "P", "E"][unit] {
        "" => format!("{bytes}B"),
        unit if size < 10.0 => format!("{size:.1}{unit}B"),
        unit => format!("{size:.0}{unit}B"),
    }
}

// ---------- what nobody has used for a day ----------------------------------------

/// What is directly in the folders and can go. A program can't go on with a folder that is only half there, such as one that it unpacked itself into,
/// so a folder goes as a whole or not at all.
fn find_old(h: &Helper, place: &Place, now: &InUse, since: i64) -> Result<Vec<PathBuf>, i32> {
    let mut old = vec![];
    for folder in place.folders {
        let Ok(folder) = Folder::open(&h.pc, Path::new(folder)) else { continue };
        for name in folder.names().unwrap_or_default() {
            let path = folder.path.join(&name);
            if now.has(&folder.path, &name) || h.keeps(&path)? {
                continue;
            }
            let idle = folder.walk(&name, &mut |_, _, path, found| match found {
                // a container can have it open under another name
                Found::Thing(seen) => seen.kind != Kind::Door && !seen.used_since(since) && !now.open.contains(&seen.id) && !place.stays(path),
                Found::Shut => false,
            });
            if idle {
                old.push(path);
            }
        }
    }
    Ok(old)
}

fn in_use(h: &Helper, place: &Place) -> Result<InUse, i32> {
    h.in_use(&place.folders.iter().map(Path::new).collect::<Vec<_>>())
}

/// Can this file go? Asked again for each one right before, because a program can start to use it at any time.
fn goes(place: &Place, now: &InUse, since: i64, path: &Path, seen: &Seen) -> bool {
    seen.is_file_or_link() && !seen.used_since(since) && !now.open.contains(&seen.id) && !place.stays(path)
}

fn preview_old(h: &mut Helper, key: &str, place: &Place) -> Step {
    h.shown.take(key);
    h.known_list()?;
    let since = h.pc.now() as i64 - DAY;
    let now = in_use(h, place)?;
    let old = find_old(h, place, &now, since)?;
    let (mut lines, mut told) = (vec![], vec![]);
    for path in old {
        let Ok((folder, name)) = Folder::around(&h.pc, &path) else { continue };
        let (mut files, mut bytes) = (0, 0);
        folder.walk(name, &mut |_, _, path, found| {
            if let Found::Thing(seen) = found
                && goes(place, &now, since, path, seen)
            {
                files += 1;
                bytes += seen.bytes;
            }
            true
        });
        if files > 0 {
            lines.push(format!("{}  {files} file(s), {:.1} MB", name_of(&path), bytes as f64 / 1048576.0));
            told.push(path); // what has no line isn't deleted either
        }
    }
    lines.sort_unstable();
    h.out.lines(lines);
    h.shown.put(key, List::Old { since, paths: told });
    Ok(())
}

fn delete_old(h: &mut Helper, key: &str, place: &Place) -> Step {
    let List::Old { since, paths } = h.approved(key)? else { return Err(CHANGED) };
    h.known_list()?;
    let now = in_use(h, place)?;
    let still = find_old(h, place, &now, since)?;
    let mut tally = Tally::default();
    for path in paths.iter().filter(|p| still.contains(p)) {
        if h.keeps(path)? {
            continue;
        }
        let Ok((folder, name)) = Folder::around(&h.pc, path) else { continue };
        let before = tally.gone;
        folder.walk(name, &mut |folder, name, path, found| {
            if let Found::Thing(seen) = found
                && goes(place, &now, since, path, seen)
            {
                tally.count(path, folder.unlink(name));
            }
            true
        });
        if tally.gone == before {
            continue; // a folder that was empty before can be waiting for something, and takes no space
        }
        folder.walk(name, &mut |folder, name, path, found| {
            if matches!(found, Found::Thing(seen) if seen.kind == Kind::Folder) && !place.stays(path) {
                let _ = folder.rmdir(name); // only if it is empty
            }
            true
        });
    }
    h.say(format!("{} file(s) deleted.", tally.gone));
    tally.end(h)
}

// ---------- folders that are emptied ----------------------------------------------

/// How much the files take that are in this folder, or this file. None: it isn't there, or is a link.
fn size_of(h: &Helper, path: &Path) -> Option<u64> {
    let mut bytes = 0;
    let (folder, name) = Folder::around(&h.pc, path).ok()?;
    if folder.look(name).ok()?.kind == Kind::Link {
        return None;
    }
    // the folder itself can be a disk of its own, but nothing in it
    let mut add = |_: &Folder, _: &OsStr, _: &Path, found: Found| {
        bytes += if let Found::Thing(Seen { kind: Kind::File, bytes, .. }) = found { *bytes } else { 0 };
        true
    };
    match Folder::open(&h.pc, path) {
        Ok(folder) => folder.walk_inside(&mut add).ok()?,
        Err(_) => folder.walk(name, &mut add),
    };
    Some(bytes)
}

/// Lists those that hold something.
fn preview_sizes(h: &mut Helper, key: &str, all: &[&str]) -> Step {
    h.shown.take(key);
    h.known_list()?;
    let mut shown = vec![];
    for path in paths(all) {
        match size_of(h, &path) {
            Some(bytes @ 1..) if !h.keeps(&path)? => {
                h.say(format!("{}  {}", path.display(), short(bytes)));
                shown.push(path);
            }
            _ => {}
        }
    }
    h.shown.put(key, List::Paths(shown));
    Ok(())
}

/// How it ends when some of it stays, for this reason. any: something else went.
pub fn end_with(any: bool, stays: Option<i32>) -> Step {
    match stays {
        None => Ok(()),
        Some(_) if any => Err(ended::PARTLY),
        Some(why) => Err(why),
    }
}

/// Deletes the files in the folders that the list has shown. The folders stay.
fn empty(h: &mut Helper, key: &str, all: &[&str]) -> Step {
    let List::Paths(shown) = h.approved(key)? else { return Err(CHANGED) };
    h.known_list()?;
    let mounts = h.mounts()?;
    let (mut any, mut stays) = (false, None);
    for path in paths(all).into_iter().filter(|p| shown.contains(p)) {
        let Ok(folder) = Folder::open(&h.pc, &path) else { continue };
        if h.spare(&[&path]).is_err() {
            stays = stays.or(Some(ended::KEPT));
            continue;
        }
        if mounts.iter().any(|m| m.place != path && m.place.starts_with(&path)) {
            h.say(format!("Left alone: something is mounted in {}.", path.display()));
            stays = stays.or(Some(ended::HELD));
            continue;
        }
        let mut tally = Tally::default();
        let walked = folder.walk_inside(&mut |folder, name, path, found| {
            match found {
                Found::Thing(seen) if seen.is_file_or_link() => tally.count(path, folder.unlink(name)),
                Found::Thing(_) => {}
                Found::Shut => tally.count(path, Err(std::io::ErrorKind::Other.into())),
            }
            true
        });
        if let Err(e) = walked {
            tally.count(&path, Err(e));
        }
        any |= tally.gone > 0;
        match tally.end(h) {
            Ok(()) => {
                any = true;
                h.say(format!("Emptied {}", path.display()));
            }
            Err(_) => stays = Some(ended::FAILED),
        }
    }
    end_with(any, stays)
}

pub fn preview_tmp(h: &mut Helper, _: &[&str]) -> Step {
    preview_old(h, "tmp", &TEMPORARY)
}
pub fn tmp(h: &mut Helper, _: &[&str]) -> Step {
    delete_old(h, "tmp", &TEMPORARY)
}
pub fn preview_root_files(h: &mut Helper, _: &[&str]) -> Step {
    preview_old(h, "root-files", &ROOT_CACHES)
}
pub fn root_files(h: &mut Helper, _: &[&str]) -> Step {
    delete_old(h, "root-files", &ROOT_CACHES)
}
pub fn preview_crash_files(h: &mut Helper, _: &[&str]) -> Step {
    preview_sizes(h, "crash-files", CRASHES)
}
pub fn crash_files(h: &mut Helper, _: &[&str]) -> Step {
    empty(h, "crash-files", CRASHES)
}
const ROOT_TRASH: &[&str] = &["/root/.local/share/Trash"];
pub fn preview_root_trash(h: &mut Helper, _: &[&str]) -> Step {
    preview_sizes(h, "root-trash", ROOT_TRASH)
}
pub fn root_trash(h: &mut Helper, _: &[&str]) -> Step {
    empty(h, "root-trash", ROOT_TRASH)
}
const APT_LISTS: &[&str] = &["/var/lib/apt/lists"];
pub fn preview_apt_lists(h: &mut Helper, _: &[&str]) -> Step {
    preview_sizes(h, "apt-lists", APT_LISTS)
}
pub fn apt_lists(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?; // an update may be using them
    empty(h, "apt-lists", APT_LISTS)
}
const SNAP_CACHE: &[&str] = &["/var/lib/snapd/cache"];
pub fn preview_snap_cache(h: &mut Helper, _: &[&str]) -> Step {
    preview_sizes(h, "snap-cache", SNAP_CACHE)
}
pub fn snap_cache(h: &mut Helper, _: &[&str]) -> Step {
    empty(h, "snap-cache", SNAP_CACHE)
}

fn var_caches(h: &Helper) -> Vec<&'static str> {
    let packages = if h.update_waits() { &[] } else { PACKAGE_CACHES };
    packages.iter().chain(VAR_CACHES).copied().collect()
}
pub fn preview_var_cache(h: &mut Helper, _: &[&str]) -> Step {
    preview_sizes(h, "var-cache", &var_caches(h))
}
pub fn var_cache(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    empty(h, "var-cache", &var_caches(h))
}

pub fn preview_root_history(h: &mut Helper, _: &[&str]) -> Step {
    preview_sizes(h, "root-history", HISTORY)
}
pub fn root_history(h: &mut Helper, _: &[&str]) -> Step {
    let List::Paths(shown) = h.approved("root-history")? else { return Err(CHANGED) };
    h.known_list()?;
    let mut end = Ok(());
    for path in paths(HISTORY) {
        if h.keeps(&path)? {
            continue;
        }
        if files::file_flags(&h.pc.path(&path)) & (files::IMMUTABLE | files::APPEND_ONLY) != 0 {
            h.say(format!("Left alone: {} is locked, probably on purpose so that nothing is saved in it.", path.display()));
            continue;
        }
        if !shown.contains(&path) {
            continue;
        }
        let Ok((folder, name)) = Folder::around(&h.pc, &path) else { continue };
        if !folder.look(name).is_ok_and(|seen| seen.kind == Kind::File) {
            continue;
        }
        let mut tally = Tally::default();
        tally.count(&path, folder.unlink(name));
        match tally.end(h) {
            Ok(()) => h.say(format!("Deleted {}", path.display())),
            Err(_) => end = Err(ended::FAILED),
        }
    }
    end
}

// ---------- the system log ----------------------------------------------------------

pub fn preview_all_logs(h: &mut Helper, _: &[&str]) -> Step {
    h.shown.take("all-logs");
    let mut shown = vec![];
    if !h.keeps(Path::new(JOURNALS[0]))? && !h.keeps(Path::new(JOURNALS[1]))? {
        let said = h.ask(&["journalctl", "--disk-usage"]);
        if !said.worked() && h.have("journalctl") {
            return h.end(ended::FAILED, "The system log doesn't say how much it holds, so nothing is deleted.");
        }
        let said = said.text();
        let is_size = |w: &&str| {
            let digits = w.strip_suffix(['B', 'K', 'M', 'G', 'T']);
            digits.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        };
        if let Some(size) = said.split_whitespace().map(|w| w.trim_end_matches('.')).find(is_size) {
            h.say(format!("system log  {size}"));
            shown = paths(&JOURNALS);
        }
    }
    h.shown.put("all-logs", List::Paths(shown));
    Ok(())
}
pub fn all_logs(h: &mut Helper, _: &[&str]) -> Step {
    let List::Paths(shown) = h.approved("all-logs")? else { return Err(CHANGED) };
    if shown.is_empty() {
        return h.known_list().map(drop); // it was kept, or its size wasn't known
    }
    h.spare(&JOURNALS.map(Path::new))?;
    h.run(&["journalctl", "--rotate"]);
    h.step(&["journalctl", "--vacuum-time=1s"])
}

pub fn logs(h: &mut Helper, _: &[&str]) -> Step {
    if !h.have("journalctl") {
        return h.unsupported();
    }
    h.spare(&JOURNALS.map(Path::new))?;
    h.step(&["journalctl", "--vacuum-time=4weeks"])
}

/// The choices of the page Logs: until when, or how much of it stays.
const PARTS: [(&str, &str); 6] = [
    ("1-day", "--vacuum-time=1d"),
    ("1-week", "--vacuum-time=1w"),
    ("4-weeks", "--vacuum-time=4weeks"),
    ("100-mb", "--vacuum-size=100M"),
    ("500-mb", "--vacuum-size=500M"),
    ("all", "--vacuum-time=1s"),
];
/// Ends of the names of text logs that were put away: "syslog.1", "dnf.log-20251201", "auth.log.2.gz". has: is there a file of this name beside it?
/// Samba writes into files such as "log.192.0.2.23", and other programs have versions at the end.
fn is_put_away(name: &str, has: impl Fn(&str) -> bool) -> bool {
    let packed = [".gz", ".xz", ".bz2", ".zst"].iter().find_map(|end| name.strip_suffix(end));
    let name = packed.unwrap_or(name);
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let ends = |mark: char| name.rsplit_once(mark).filter(|(before, _)| !before.is_empty());
    let is_day = |text: &str| ["19", "20"].contains(&&text[..2]) && ("01"..="12").contains(&&text[4..6]) && ("01"..="31").contains(&&text[6..8]);
    ends('.').is_some_and(|(before, last)| last == "old" || digits(last) && last.len() <= 3 && (packed.is_some() || has(before)))
        || ends('-').is_some_and(|(_, last)| digits(last) && (last.len() == 8 && is_day(last) || last.len() == 10))
}

/// What the choice means: its name, the option of journalctl, and whether text files go, too.
fn part_of<'a>(h: &Helper, words: &[&'a str]) -> Result<(&'a str, &'static str, bool), i32> {
    let (part, files) = match words {
        [part] => (*part, false),
        [part, "and-files"] => (*part, true),
        _ => return h.end(WRONG, "Refused: unknown choice."),
    };
    match PARTS.iter().find(|(name, _)| *name == part) {
        Some((_, option)) => Ok((part, option, files && !part.ends_with("-mb"))), // by its size, only the system log can go
        None => h.end(WRONG, "Refused: unknown choice."),
    }
}

/// Goes through the text files in /var/log that nothing writes into any more, of this age. The lists of who signed in stay.
fn old_text_logs(h: &Helper, part: &str, each: &mut dyn FnMut(&Folder, &OsStr, &Path, &Seen)) -> Step {
    let days = match part {
        "1-day" => 1,
        "1-week" => 7,
        "4-weeks" => 28,
        "all" => 0,
        _ => return Ok(()), // the others are sizes
    };
    let before = h.pc.now() as i64 - days * 86400;
    let (mounts, top) = (h.mounts()?, Path::new("/var/log"));
    let now = h.in_use(&[top])?;
    let folder = Folder::open(&h.pc, top).map_err(|_| ended::FAILED)?;
    let walked = folder.walk_inside(&mut |folder, name, path, found| {
        let Found::Thing(seen) = found else { return true };
        let text = name.to_string_lossy();
        let signs = ["wtmp", "btmp", "lastlog", "faillog"].iter().any(|kept| text.starts_with(kept));
        let journal = path.starts_with("/var/log/journal");
        let open = now.open.contains(&seen.id) || path.parent() == Some(top) && now.has(top, name);
        let old = seen.kind == Kind::File && !signs && !journal && seen.written_before(before) && !open;
        let away = old && is_put_away(&text, |other| folder.look(OsStr::new(other)).is_ok());
        if away && !mounts.iter().any(|m| m.place != top && m.place.starts_with(top) && path.starts_with(&m.place)) && h.keeps(path) == Ok(false) {
            each(folder, name, path, seen);
        }
        true
    });
    walked.map(drop).or_else(|e| h.end(ended::FAILED, format!("Not everything in /var/log could be read: {e}")))
}

/// preview-older-logs: the text files that would go. The system log has no list, only a size.
pub fn preview_older_logs(h: &mut Helper, words: &[&str]) -> Step {
    let key = format!("older-logs {}", words.join(" "));
    h.shown.take(&key);
    let (part, _, files) = part_of(h, words)?;
    let mut list = vec![];
    if files {
        let mut lines = vec![];
        old_text_logs(h, part, &mut |_, _, path, seen| {
            lines.push(format!("{}  {}", name_of(path), short(seen.bytes)));
            list.push(path.to_path_buf());
        })?;
        lines.sort_unstable();
        h.out.lines(lines);
        if list.is_empty() {
            h.say("no text log of that age");
        }
    }
    h.shown.put(&key, List::Paths(list));
    Ok(())
}

/// older-logs <which of `PARTS`> [and-files]: also the text files in /var/log that nothing writes into any more, of the same age, as the list has
/// shown them.
pub fn older_logs(h: &mut Helper, words: &[&str]) -> Step {
    let (part, option, files) = part_of(h, words)?;
    let shown = if files { h.approved(&format!("older-logs {}", words.join(" ")))? } else { List::Paths(vec![]) };
    let List::Paths(shown) = shown else { return Err(CHANGED) };
    h.spare(&JOURNALS.map(Path::new))?;
    let mut end = Ok(());
    if h.have("journalctl") {
        // It deletes whole files, by their first message. By age, the file of now would be one of them, up to the last minute
        if part == "all" || part.ends_with("-mb") {
            h.run(&["journalctl", "--rotate"]);
        }
        end = h.step(&["journalctl", option]);
    } else if shown.is_empty() {
        return h.unsupported();
    }
    if shown.is_empty() {
        return end;
    }
    let (mut tally, mut bytes) = (Tally::default(), 0);
    let walked = old_text_logs(h, part, &mut |folder, name, path, seen| {
        if shown.iter().any(|one| one == path) {
            let done = folder.unlink(name);
            bytes += if done.is_ok() { seen.bytes } else { 0 };
            tally.count(path, done);
        }
    });
    if tally.gone > 0 {
        h.say(format!("Old text logs in /var/log: {} files, {} deleted", tally.gone, short(bytes)));
    }
    end.and(walked).and(tally.end(h))
}

// ---------- old versions of snaps ---------------------------------------------------

/// Name and revision of each version that a newer one has replaced. An app that is turned off has "disabled" on its only version, too, and after a
/// way back to an older version, the newer one has it.
fn old_snaps(h: &Helper) -> Result<Vec<(String, String)>, i32> {
    let mut on = BTreeMap::new();
    let mut old = vec![];
    let said = h.ask(&["snap", "list", "--all"]);
    if !said.worked() && h.have("snap") {
        return h.end(ended::FAILED, "Snap doesn't answer, so nothing is removed.");
    }
    for row in said.lines() {
        let words: Vec<&str> = row.split_whitespace().collect();
        let (Some(name), Some(revision), Some(notes)) = (words.first(), words.get(2), words.last()) else { continue };
        if notes.split(',').any(|n| n == "disabled") {
            old.push((name.to_string(), revision.to_string()));
        } else {
            on.insert(name.to_string(), revision.to_string());
        }
    }
    let number = |r: &str| r.strip_prefix('x').unwrap_or(r).parse::<u32>().ok();
    let is_older = |name: &str, one: &str| on.get(name).is_some_and(|now| number(one).zip(number(now)).is_some_and(|(one, now)| one < now));
    let mut list = vec![];
    for (name, revision) in old.into_iter().filter(|(name, revision)| is_snap(name) && is_older(name, revision)) {
        if !h.keeps_snap(&name)? {
            list.push((name, revision));
        }
    }
    Ok(list)
}

pub fn preview_snap_old(h: &mut Helper, _: &[&str]) -> Step {
    h.shown.take("snap-old");
    h.known_list()?;
    let list = old_snaps(h)?;
    h.out.lines(list.iter().map(|(name, revision)| format!("{name} {revision}")));
    h.shown.put("snap-old", List::Snaps(list));
    Ok(())
}
pub fn snap_old(h: &mut Helper, _: &[&str]) -> Step {
    let List::Snaps(shown) = h.approved("snap-old")? else { return Err(CHANGED) };
    h.known_list()?;
    let mut end = Ok(());
    for (name, revision) in old_snaps(h)?.into_iter().filter(|snap| shown.contains(snap)) {
        end = h.step(&["snap", "remove", &format!("--revision={revision}"), &name]).and(end);
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::helper::CHANGED;
    use crate::testing::{Bench, words};
    use std::fs;

    /// Three days after everything in it was made.
    fn later() -> Bench {
        let mut b = Bench::new();
        b.pc = b.pc.clone().at(now() + 3.0 * 86400.0);
        b
    }

    fn now() -> f64 {
        crew_base::text::now()
    }

    fn put(b: &Bench, names: &[&str]) {
        names.iter().for_each(|name| drop(b.pc.put(name, "x".repeat(5000))));
    }

    fn there(b: &Bench, folder: &str) -> Vec<String> {
        b.pc.list(folder).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    fn touch(b: &Bench, name: &str, read: f64, written: f64) {
        let time = |at: f64| std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(at);
        let file = fs::File::open(b.pc.path(name)).unwrap();
        file.set_times(fs::FileTimes::new().set_accessed(time(read)).set_modified(time(written))).unwrap();
    }

    #[test]
    fn a_folder_goes_as_a_whole_or_not_at_all() {
        let b = later();
        let used = ["changed", "inside", "mapped", "open", "read", "removed", "server"];
        for kind in used.iter().chain(&["idle", "odd [a]* $(touch pwned)\n-name"]) {
            put(&b, &[&format!("/tmp/{kind}/lib/one"), &format!("/tmp/{kind}/lib/two"), &format!("/tmp/{kind}/three")]);
        }
        put(&b, &["/var/tmp/single"]);
        let late = b.pc.now();
        touch(&b, "/tmp/read/lib/one", late, 1.0);
        touch(&b, "/tmp/changed/three", 1.0, late);
        touch(&b, "/tmp/removed/lib", 1.0, late);
        let _server = std::os::unix::net::UnixListener::bind(b.pc.path("/tmp/server/s")).unwrap();
        b.link("/proc/70/fd/3", "/tmp/open/three");
        b.link("/proc/70/map_files/1-2", "/tmp/mapped/three");
        b.link("/proc/70/cwd", "/tmp/inside");
        let mut h = b.helper();
        assert_eq!(h.act("preview-tmp"), Ok(()));
        assert_eq!(
            b.said(),
            "/tmp/idle  3 file(s), 0.0 MB\n/tmp/odd [a]* $(touch pwned)?-name  3 file(s), 0.0 MB\n/var/tmp/single  1 file(s), 0.0 MB\n"
        );
        assert_eq!(h.act("tmp"), Ok(()));
        assert_eq!(b.said(), "7 file(s) deleted.\n");
        assert_eq!((there(&b, "/tmp"), there(&b, "/var/tmp")), (used.map(String::from).to_vec(), vec![]));
        assert!(used.iter().all(|kind| b.pc.exists(format!("/tmp/{kind}/lib/one")) && b.pc.exists(format!("/tmp/{kind}/three"))));
        assert_eq!(h.act("tmp"), Err(CHANGED)); // one approval is good for one deletion
        assert_eq!(b.said(), "Refused: this list was not shown first.\n");
    }

    #[test]
    fn text_logs_that_were_put_away() {
        let away = ["syslog.1", "dnf.log-20251201", "auth.log.2.gz", "Xorg.0.log.old", "audit/audit.log.1"];
        // still written to, open, of today, no log that was put away, and who signed in
        let stay = [
            "syslog",
            "samba/log.192.0.2.23",
            "vpn-10.0.0.7",
            "backup/server-3.14",
            "job-12345678",
            "wtmp-20251201",
            "boot.log-20251202",
            "dnf.log.1",
        ];
        let b = later();
        for name in away.iter().chain(&stay).chain(&["audit/audit.log", "dnf.log"]) {
            put(&b, &[&format!("/var/log/{name}")]);
            touch(&b, &format!("/var/log/{name}"), 1.0, if *name == "dnf.log.1" { b.pc.now() } else { 1.0 });
        }
        b.link("/proc/70/fd/3", "/var/log/boot.log-20251202");
        b.program("journalctl", "echo \"RAN $*\"");
        let mut h = b.helper();
        assert_eq!((h.act("older-logs 1-week and-files"), b.said()), (Err(CHANGED), "Refused: this list was not shown first.\n".into()));
        assert_eq!(h.act("preview-older-logs 1-week and-files"), Ok(()));
        let said = b.said();
        let mut names: Vec<&str> = said.lines().filter_map(|line| line.strip_prefix("/var/log/")?.split(' ').next()).collect();
        let mut want = away;
        names.sort_unstable();
        want.sort_unstable();
        assert_eq!(names, want);
        assert_eq!(h.act("older-logs 4-weeks and-files"), Err(CHANGED)); // the list was for another choice
        b.said();
        put(&b, &["/var/log/late.1", "/var/log/late"]);
        touch(&b, "/var/log/late.1", 1.0, 1.0);
        assert_eq!(h.act("older-logs 1-week and-files"), Ok(()));
        assert!(b.said().contains("RAN --vacuum-time=1w\nOld text logs in /var/log: 5 files, "));
        assert!(away.iter().all(|name| !b.pc.exists(format!("/var/log/{name}"))));
        assert!(stay.iter().chain(&["late.1", "dnf.log"]).all(|name| b.pc.exists(format!("/var/log/{name}"))));
        // the system log alone needs no list
        assert_eq!((h.act("older-logs 500-mb"), b.said()), (Ok(()), "RAN --rotate\nRAN --vacuum-size=500M\n".into()));
        assert_eq!((h.act("preview-older-logs all and-files"), b.said().contains("late.1")), (Ok(()), true));
    }

    #[test]
    fn nothing_that_is_a_day_old_or_less() {
        let b = Bench::new();
        put(&b, &["/tmp/new"]);
        let mut h = b.helper();
        assert_eq!((h.act("preview-tmp"), h.act("tmp"), b.said()), (Ok(()), Ok(()), "0 file(s) deleted.\n".into()));
        assert!(b.pc.exists("/tmp/new"));
    }

    #[test]
    fn what_isnt_rubbish_stays() {
        let b = later();
        let stays = [
            "/tmp/letter_123_autosave.blend",
            "/tmp/notes-Autosave/1",
            "/tmp/quit.blend",
            "/tmp/audacity-me/project1/b08.au",
            "/tmp/vi.recover/vi.a",
            "/tmp/x/.letter.txt.swp",
            "/tmp/.X11-unix/X0",
            "/tmp/ssh-abc/agent.1",
            "/tmp/.X0-lock",
            "/tmp/krb5cc_1000",
            "/tmp/xauth_abc",
        ];
        put(&b, &stays);
        fs::create_dir_all(b.pc.path("/tmp/made-at-the-start")).unwrap(); // a program's empty folder
        put(&b, &["/precious/file"]);
        b.link("/tmp/link", b.pc.path("/precious"));
        let mut h = b.helper();
        assert_eq!((h.act("preview-tmp"), h.act("tmp")), (Ok(()), Ok(())));
        assert!(stays.iter().chain(&["/tmp/made-at-the-start", "/precious/file"]).all(|p| b.pc.exists(p)));
        assert!(!b.pc.path("/tmp/link").is_symlink()); // only the link itself
    }

    #[test]
    fn a_folder_with_something_that_must_stay_stays_whole() {
        let b = later();
        for name in ["scene/quit.blend", "work/autosave/letter", "shell/ssh-abc/agent.1", "edit/deep/.letter.txt.swp"] {
            let folder = name.split('/').next().unwrap();
            put(&b, &[&format!("/tmp/{name}"), &format!("/tmp/{folder}/another")]);
        }
        put(&b, &["/tmp/rubbish/x"]);
        let mut h = b.helper();
        assert_eq!((h.act("preview-tmp"), h.act("tmp"), b.said()), (Ok(()), Ok(()), "/tmp/rubbish  1 file(s), 0.0 MB\n1 file(s) deleted.\n".into()));
        assert_eq!(there(&b, "/tmp"), ["edit", "scene", "shell", "work"]);
        assert!(["edit", "scene", "shell", "work"].iter().all(|f| b.pc.exists(format!("/tmp/{f}/another"))));
    }

    #[test]
    fn only_what_was_listed_and_is_still_idle() {
        let b = later();
        put(&b, &["/tmp/held", "/tmp/listed", "/tmp/opened/a", "/tmp/kept/a"]);
        b.link("/proc/70/fd/3", "/tmp/held");
        let mut h = b.helper();
        assert_eq!(h.act("preview-tmp"), Ok(()));
        // in use when the list was made, and isn't any more. And the other way round
        b.link("/proc/70/fd/3", "/tmp/opened/a");
        assert_eq!(h.act(&format!("keep {}", words(&["f/tmp/kept/a"]))), Ok(()));
        b.said();
        assert_eq!((h.act("tmp"), b.said()), (Ok(()), "1 file(s) deleted.\n".into()));
        assert_eq!(there(&b, "/tmp"), ["held", "kept", "opened"]);
    }

    #[test]
    fn a_file_that_is_open_under_another_name() {
        let b = later();
        put(&b, &["/tmp/a/one", "/tmp/a/two"]);
        let real = b.pc.path("/tmp/a/one");
        if !real.starts_with("/tmp") {
            return; // this needs a real path that begins like the made-up one
        }
        b.link("/proc/70/fd/3", &real);
        let mut h = b.helper();
        assert_eq!((h.act("preview-tmp"), h.act("tmp")), (Ok(()), Ok(())));
        assert_eq!(there(&b, "/tmp/a"), ["one", "two"]); // a folder goes as a whole or not at all
    }

    #[test]
    fn nothing_without_the_never_touch_list() {
        let b = later();
        put(&b, &["/tmp/a", "/var/crash/a", "/root/.bash_history"]);
        b.tells(&["journalctl", "snap"]);
        let mut h = b.helper();
        for key in ["tmp", "root-files", "crash-files", "root-history", "root-trash", "var-cache", "apt-lists", "snap-cache", "snap-old", "all-logs"]
        {
            h.never = None;
            assert_eq!(h.act(&format!("preview-{key}")), Err(ended::KEPT), "{key}");
            assert_eq!(b.said(), "Your never-touch list can't be read, so nothing is deleted.\n");
            h.never = Some(Never::default());
            assert_eq!(h.act(&format!("preview-{key}")), Ok(()), "{key}");
            h.never = None;
            b.said();
            assert_eq!(h.act(key), Err(ended::KEPT), "{key}");
            assert_eq!(b.said(), "Your never-touch list can't be read, so nothing is deleted.\n");
        }
        h.never = None;
        assert_eq!(h.act("logs"), Err(ended::KEPT));
        assert!(["/tmp/a", "/var/crash/a", "/root/.bash_history"].iter().all(|p| b.pc.exists(p)));
    }

    #[test]
    fn the_caches_of_the_admin_account() {
        let b = later();
        let stays = [
            "ide/JetBrains/IDEA/LocalHistory/changes",
            "rclone/vfs/remote/f",
            "pypoetry/virtualenvs/a/bin/python",
            "ms-playwright/mcp-chrome-profile/Default/Cookies",
            "deno/location_data/a/kv.sqlite3",
            "obexd/photo.jpg",
            "zsh/history",
            "lm-studio/conversations/1",
            "vim/.letter.txt.swp",
            "huggingface/lerobot/me/episode",
            "inkscape/auto-save/x",
            "used/a",
            "used/b",
        ]
        .map(|n| format!("/root/.cache/{n}"));
        put(&b, &stays.each_ref().map(String::as_str));
        put(&b, &["/root/.cache/pip/http/a", "/root/.cache/pip/http/b", "/tmp/a"]);
        touch(&b, "/root/.cache/used/a", b.pc.now(), 1.0);
        let mut h = b.helper();
        assert_eq!((h.act("preview-root-files"), b.said()), (Ok(()), "/root/.cache/pip  2 file(s), 0.0 MB\n".into()));
        assert_eq!((h.act("preview-tmp"), h.act("root-files")), (Ok(()), Ok(())));
        assert!(stays.iter().all(|p| b.pc.exists(p)) && !b.pc.exists("/root/.cache/pip") && b.pc.exists("/tmp/a"));
        assert_eq!(h.act("root-files"), Err(CHANGED));
    }

    #[test]
    fn what_is_mounted_stays() {
        // such as the PC's own home folder in a build environment. It has the same device number as the rest of the disk
        let b = later();
        put(&b, &["/tmp/build root/home/letter", "/tmp/other", "/var/crash/in/letter"]);
        let row = |place: &str| format!("31 22 8:1 /home {place} rw - ext4 /dev/sda1 rw\n");
        b.pc.put("/proc/self/mountinfo", format!("22 1 8:1 / / rw - ext4 /dev/sda1 rw\n{}{}", row("/tmp/build\\040root/home"), row("/var/crash/in")));
        let mut h = b.helper();
        assert_eq!((h.act("preview-tmp"), h.act("tmp"), there(&b, "/tmp")), (Ok(()), Ok(()), vec!["build root".to_string()]));
        assert!(b.pc.exists("/tmp/build root/home/letter"));
        b.said();
        assert_eq!((h.act("preview-crash-files"), h.act("crash-files")), (Ok(()), Err(ended::HELD)));
        assert!(b.pc.exists("/var/crash/in/letter") && b.said().ends_with("Left alone: something is mounted in /var/crash.\n"));
    }

    #[test]
    fn folders_are_emptied() {
        let b = Bench::new();
        put(
            &b,
            &["/root/.local/share/Trash/files/a/letter", "/root/.local/share/Trash/info/letter.trashinfo", "/root/.cache/other/x", "/precious/x"],
        );
        b.link("/root/.local/share/Trash/files/link", b.pc.path("/precious"));
        let mut h = b.helper();
        assert_eq!((h.act("preview-root-trash"), b.said()), (Ok(()), "/root/.local/share/Trash  16KB\n".into()));
        assert_eq!((h.act("root-trash"), b.said()), (Ok(()), "Emptied /root/.local/share/Trash\n".into()));
        assert_eq!(there(&b, "/root/.local/share/Trash/files"), ["a"]); // the folders stay
        assert!(b.pc.exists("/root/.cache/other/x") && b.pc.exists("/precious/x"));
        assert_eq!((h.act("preview-root-trash"), b.said(), h.shown.is_empty("root-trash")), (Ok(()), String::new(), true));
        // a link instead of the folder
        fs::remove_dir_all(b.pc.path("/root/.local/share/Trash")).unwrap();
        b.link("/root/.local/share/Trash", b.pc.path("/precious"));
        assert_eq!((h.act("preview-root-trash"), b.said()), (Ok(()), String::new()));
        assert_eq!((h.act("root-trash"), b.pc.exists("/precious/x")), (Ok(()), true));
    }

    #[test]
    fn a_folder_that_was_not_on_the_list_stays() {
        let b = Bench::new();
        put(&b, &["/var/crash/a"]);
        let mut h = b.helper();
        assert_eq!(h.act("preview-crash-files"), Ok(()));
        put(&b, &["/var/lib/systemd/coredump/new"]);
        h.never = Never::read(&words(&["f/var/crash/a"]));
        b.said();
        assert_eq!(h.act("crash-files"), Err(ended::KEPT));
        assert_eq!(b.said(), "/var/crash stays: it is on your never-touch list, or a part of it is.\n");
        assert!(b.pc.exists("/var/crash/a") && b.pc.exists("/var/lib/systemd/coredump/new"));
        assert_eq!((h.act("preview-crash-files"), b.said()), (Ok(()), "/var/lib/systemd/coredump  8.0KB\n".into()));
        // one of two comes onto the list while the question is open
        h.never = Some(Never::default());
        assert_eq!(h.act("preview-crash-files"), Ok(()));
        h.never = Never::read(&words(&["f/var/crash/a"]));
        assert_eq!(h.act("crash-files"), Err(ended::PARTLY));
        assert!(b.pc.exists("/var/crash/a") && !b.pc.exists("/var/lib/systemd/coredump/new"));
    }

    #[test]
    fn caches_while_a_package_manager_works() {
        let b = Bench::new();
        put(&b, &["/var/cache/dnf/a", "/var/lib/apt/lists/a"]);
        let mut h = b.helper();
        assert_eq!((h.act("preview-var-cache"), h.act("preview-apt-lists")), (Ok(()), Ok(())));
        b.process(50, 1, "dnf", "/usr/bin/dnf5", &["dnf", "upgrade"]);
        assert_eq!((h.act("var-cache"), h.act("apt-lists")), (Err(ended::BUSY), Err(ended::BUSY)));
        assert!(b.pc.exists("/var/cache/dnf/a") && b.pc.exists("/var/lib/apt/lists/a"));
        fs::remove_dir_all(b.pc.path("/proc/50")).unwrap();
        assert_eq!((h.act("var-cache"), h.act("apt-lists")), (Ok(()), Ok(())));
        assert!(!b.pc.exists("/var/cache/dnf/a") && !b.pc.exists("/var/lib/apt/lists/a"));
    }

    #[test]
    fn a_prepared_offline_update_stays() {
        let b = Bench::new();
        put(&b, &["/var/cache/PackageKit/a", "/var/cache/man/a", "/var/cache/debconf/a", "/var/cache/zypp/a"]);
        let mut h = b.helper();
        assert_eq!(h.act("preview-var-cache"), Ok(()));
        assert_eq!(b.said(), "/var/cache/PackageKit  8.0KB\n/var/cache/zypp  8.0KB\n/var/cache/man  8.0KB\n");
        b.link("/system-update", "/nowhere");
        assert_eq!((h.act("var-cache"), b.said()), (Ok(()), "Emptied /var/cache/man\n".into()));
        assert!(b.pc.exists("/var/cache/PackageKit/a") && b.pc.exists("/var/cache/zypp/a"));
    }

    #[test]
    fn the_history_of_the_admin_account() {
        let b = Bench::new();
        put(&b, &["/root/.bash_history", "/root/.zsh_history", "/precious"]);
        b.link("/root/.history", b.pc.path("/precious"));
        let mut h = b.helper();
        assert_eq!((h.act("preview-root-history"), b.said()), (Ok(()), "/root/.bash_history  8.0KB\n/root/.zsh_history  8.0KB\n".into()));
        put(&b, &["/root/.python_history"]); // not on the list
        h.never = Never::read(&words(&["f/root/.zsh_history"]));
        assert_eq!((h.act("root-history"), b.said()), (Ok(()), "Deleted /root/.bash_history\n".into()));
        assert!(["/root/.zsh_history", "/root/.python_history", "/precious"].iter().all(|p| b.pc.exists(p)));
    }

    /// Sets the lock of chattr on a file of the test. False: this disk has none, or this isn't root.
    fn lock(path: &Path, on: bool) -> bool {
        let mut flags: libc::c_long = if on { files::IMMUTABLE as libc::c_long } else { 0 };
        let file = fs::File::open(path).unwrap();
        // SAFETY: the kernel only reads a number that belongs to this function
        unsafe { libc::ioctl(std::os::fd::AsRawFd::as_raw_fd(&file), libc::FS_IOC_SETFLAGS as _, &mut flags) == 0 }
    }

    #[test]
    fn what_is_locked_stays_and_is_said() {
        let b = later();
        put(&b, &["/tmp/rubbish/locked", "/tmp/rubbish/x", "/root/.bash_history", "/var/crash/locked", "/var/crash/other"]);
        let locked = ["/tmp/rubbish/locked", "/root/.bash_history", "/var/crash/locked"].map(|p| b.pc.path(p));
        if !lock(&locked[0], true) {
            return;
        }
        assert!(lock(&locked[1], true) && lock(&locked[2], true));
        let mut h = b.helper();
        for key in ["tmp", "root-history", "crash-files"] {
            assert_eq!(h.act(&format!("preview-{key}")), Ok(()));
        }
        b.said();
        let ends = [h.act("tmp"), h.act("root-history"), h.act("crash-files"), h.act("preview-crash-files").and_then(|()| h.act("crash-files"))];
        let there = locked.each_ref().map(|p| p.exists() && files::file_flags(p) & files::IMMUTABLE != 0);
        locked.iter().for_each(|p| assert!(lock(p, false)));
        assert_eq!(ends, [Err(ended::PARTLY), Ok(()), Err(ended::PARTLY), Err(ended::FAILED)]);
        assert_eq!(there, [true; 3]);
        let said = b.said();
        assert!(
            said.starts_with(
                "1 file(s) deleted.\n1 file(s) couldn't be deleted, for example /tmp/rubbish/locked. They can be locked with chattr.\n\
                 Left alone: /root/.bash_history is locked, probably on purpose so that nothing is saved in it.\n"
            ) && said.ends_with("1 file(s) couldn't be deleted, for example /var/crash/locked. They can be locked with chattr.\n"),
            "{said}"
        );
    }

    #[test]
    fn file_names_cant_pretend_to_be_an_answer() {
        let b = later();
        put(&b, &["/tmp/a\x1eEND 0", "/tmp/b\x1b[2J"]);
        let mut h = b.helper();
        assert_eq!(h.act("preview-tmp"), Ok(()));
        assert_eq!(b.said(), "/tmp/a?END 0  1 file(s), 0.0 MB\n/tmp/b?[2J  1 file(s), 0.0 MB\n");
    }

    #[test]
    fn the_system_log() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("logs"), Err(ended::MISSING));
        b.program(
            "journalctl",
            "[ \"$1\" = --disk-usage ] && echo 'Archived and active journals take up 1.2G in the file system.' || echo \"RAN $*\"",
        );
        b.said();
        assert_eq!((h.act("preview-all-logs"), b.said()), (Ok(()), "system log  1.2G\n".into()));
        assert_eq!((h.act("all-logs"), b.said()), (Ok(()), "RAN --rotate\nRAN --vacuum-time=1s\n".into()));
        assert_eq!((h.act("logs"), b.said()), (Ok(()), "RAN --vacuum-time=4weeks\n".into()));
        assert_eq!(h.act("preview-all-logs"), Ok(()));
        h.never = Never::read(&words(&["f/var/log"]));
        b.said();
        assert_eq!((h.act("all-logs"), h.act("logs")), (Err(ended::KEPT), Err(ended::KEPT)));
        assert!(!b.said().contains("RAN"));
        assert_eq!((h.act("preview-all-logs"), b.said()), (Ok(()), String::new()));
        h.never = Some(Never::default());
        assert_eq!((h.act("all-logs"), b.said()), (Ok(()), String::new())); // the list was empty
    }

    #[test]
    fn a_part_of_the_logs() {
        let b = Bench::new();
        let mut h = b.helper();
        b.program("journalctl", "echo \"RAN $*\"");
        for name in [
            "syslog",
            "syslog.1",
            "syslog.2.gz",
            "dnf.log-20251201",
            "Xorg.0.log.old",
            "Xorg.0.log",
            "wtmp.1",
            "btmp-20251201",
            "apt/history.log.1.gz",
            "journal/x.1",
            "cups/v1.4",
            "app-2",
        ] {
            let file = b.pc.put(&format!("/var/log/{name}"), "x");
            let days = if name == "syslog.1" { 3 } else { 30 };
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86400);
            std::fs::File::options().write(true).open(file).unwrap().set_modified(at).unwrap();
        }
        for (words, runs) in [
            ("1-week", "RAN --vacuum-time=1w\n"),
            ("500-mb and-files", "RAN --rotate\nRAN --vacuum-size=500M\n"),
            ("all", "RAN --rotate\nRAN --vacuum-time=1s\n"),
            ("1-week and-files", "RAN --vacuum-time=1w\nOld text logs in /var/log: 4 files, 16KB deleted\n"),
        ] {
            h.act(&format!("preview-older-logs {words}")).unwrap();
            b.said();
            assert_eq!((h.act(&format!("older-logs {words}")), b.said()), (Ok(()), runs.to_string()), "{words}");
        }
        for name in ["syslog", "syslog.1", "Xorg.0.log", "wtmp.1", "btmp-20251201", "journal/x.1", "cups/v1.4", "app-2"] {
            assert!(b.pc.exists(format!("/var/log/{name}")), "{name}");
        }
        for words in ["", "2-weeks", "1-week x", "1-week and-files x", "--vacuum-time=1s"] {
            assert_eq!(h.act(&format!("older-logs {words}")), Err(WRONG), "{words}");
        }
        h.never = Never::read(&words(&["f/var/log/syslog.1"]));
        assert_eq!((h.act("preview-older-logs all and-files"), h.act("older-logs all and-files")), (Ok(()), Ok(())));
        assert!(b.pc.exists("/var/log/syslog.1"));
        h.never = Never::read(&words(&["f/var/log/journal"]));
        assert_eq!(h.act("older-logs all"), Err(ended::KEPT));
    }

    #[test]
    fn an_app_that_is_turned_off_stays() {
        let b = Bench::new();
        // of inkscape, the older one is in use again
        let rows = "inkscape 1 40 latest/stable x -\\ninkscape 1 41 latest/stable x disabled\\ninkscape 1 39 latest/stable x disabled\\ngimp 2.10 400 latest/stable x disabled\\ngimp 2.10 412 latest/stable x -\\nobsidian 1.5 26 latest/stable x disabled,classic\\n\
                    obsidian 1.5 27 latest/stable x disabled,classic\\nslack 4 9 latest/stable x classic\\nslack 4 8 latest/stable x disabled\\n-x 1 1 a b disabled\\n-x 1 2 a b -\\n";
        b.program("snap", &format!("[ \"$1\" = list ] && printf 'Name Version Rev Tracking Publisher Notes\\n{rows}' || echo \"RAN $*\""));
        let mut h = b.helper();
        assert_eq!((h.act("preview-snap-old"), b.said()), (Ok(()), "inkscape 39\ngimp 400\nslack 8\n".into()));
        h.never = Never::read(&words(&["pslack"]));
        assert_eq!((h.act("snap-old"), b.said()), (Ok(()), "RAN remove --revision=39 inkscape\nRAN remove --revision=400 gimp\n".into()));
    }

    #[test]
    fn sizes_as_numfmt_writes_them() {
        let all = [512, 1024, 1025, 5120, 10137, 10240, 12289, 1048575, 1048576, 1572865, 5 << 30, 1023 << 10];
        assert_eq!(all.map(short), ["512B", "1.0KB", "1.1KB", "5.0KB", "9.9KB", "10KB", "13KB", "1.0MB", "1.0MB", "1.6MB", "5.0GB", "1023KB"]);
    }
}
