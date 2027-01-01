// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app and its admin helper both have to know about PhotoRec, which finds deleted files, and TestDisk, which finds lost partitions.

/// The actions.
pub const RECOVER: &str = "recover-files";
pub const SEARCH: &str = "find-partitions";
pub const PUT_BACK: &str = "put-partition-back";

/// Where to look for files.
pub const WHOLE: &str = "whole";
pub const FREE: &str = "free";
/// How to look for partitions.
pub const QUICK: &str = "quick";
pub const DEEP: &str = "deep";

/// Kinds of files, and by which names PhotoRec knows them. Only names that version 7.1 has already: it gives up when it doesn't know one.
#[rustfmt::skip]
pub const GROUPS: [(&str, &[&str]); 6] = [
    ("pictures", &["jpg", "png", "gif", "bmp", "tif", "crw", "raf", "orf", "rw2", "x3f", "mrw", "psd", "xcf"]),
    // riff: also WAV and WebP. mov: also MP4, M4A and HEIC
    ("videos", &["mov", "mkv", "riff", "asf", "mpg", "flv", "m2ts"]),
    ("music", &["mp3", "ogg", "flac", "mid", "ape", "aif", "amr", "mov", "riff", "asf"]),
    // doc: also XLS and PPT. zip: also DOCX, XLSX and ODT
    ("documents", &["doc", "zip", "pdf"]),
    // also RTF, web pages and source code: that can be very many
    ("texts", &["txt"]),
    ("archives", &["zip", "rar", "7z", "gz", "bz2", "xz", "tar"]),
];
/// Instead of the groups: every kind that PhotoRec knows.
pub const EVERYTHING: &str = "everything";

/// The file systems in which PhotoRec can tell what is free.
pub fn knows_free_space(kind: &str) -> bool {
    ["ext2", "ext3", "ext4", "vfat", "exfat", "ntfs"].contains(&kind)
}

/// The words that PhotoRec gets behind the name of the drive. None: none of these is a group.
pub fn wishes(groups: &[&str], free: bool) -> Option<String> {
    let mut words = vec!["partition_none", "fileopt"];
    if groups == [EVERYTHING] {
        words.extend(["everything", "enable"]);
    } else {
        words.extend(["everything", "disable"]);
        let mut kinds: Vec<&str> = vec![];
        for group in groups {
            let (_, some) = GROUPS.iter().find(|(name, _)| name == group)?;
            kinds.extend(some.iter().filter(|kind| !kinds.contains(kind)).collect::<Vec<_>>());
        }
        if kinds.is_empty() {
            return None;
        }
        words.extend(kinds.iter().flat_map(|kind| [*kind, "enable"]));
    }
    words.extend([if free { "freespace" } else { "wholespace" }, "search"]);
    Some(words.join(","))
}

/// A partition that TestDisk has found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Found {
    /// In bytes.
    pub start: u64,
    pub size: u64,
    pub label: String,
    /// What TestDisk says of its file system, such as "FAT32, blocksize=512".
    pub about: String,
}

impl Found {
    pub fn end(&self) -> u64 {
        self.start.saturating_add(self.size)
    }

    pub fn overlaps(&self, start: u64, size: u64) -> bool {
        self.start < start.saturating_add(size) && start < self.end()
    }
}

fn is_number(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())
}

/// Start and size out of: echo "0 SIZE linear DRIVE START" | dmsetup create test0
fn hint(line: &str) -> Option<(u64, u64)> {
    let table = line.strip_prefix("echo \"0 ")?.split_once("\" | dmsetup create test")?.0;
    let words: Vec<&str> = table.split_whitespace().collect();
    let [size, "linear", .., start] = words[..] else { return None };
    let bytes = |word: &str| word.parse::<u64>().ok()?.checked_mul(512);
    Some((bytes(start)?, bytes(size)?))
}

/// The name in a line of a result, which has at least three numbers before it. None: this line says something else.
fn name_in(line: &str) -> Option<String> {
    let line = line.strip_prefix(' ')?;
    let ends = line.match_indices(" [").map(|(at, _)| at).chain([line.len()]);
    let is_row = |end: &usize| line[..*end].split_whitespace().rev().take(3).filter(|word| is_number(word)).count() == 3;
    let end = ends.into_iter().find(is_row)?;
    // a table of the kind GPT has names of its own, and the one of the file system comes behind them
    let names = line[end..].trim().trim_start_matches('[').strip_suffix(']').unwrap_or_default();
    Some(names.rsplit("] [").next().unwrap_or_default().trim().to_string())
}

/// The last results in TestDisk's log. The numbers come from the hints below them, which are always in pieces of 512 bytes. None: it hasn't come to
/// any.
pub fn found(log: &str) -> Option<Vec<Found>> {
    let lines: Vec<&str> = log.lines().map(str::trim_end).collect();
    let at = lines.iter().rposition(|line| *line == "Results")?;
    let mut named: Vec<(String, String)> = vec![];
    let mut numbers = vec![];
    let mut in_list = true;
    for line in &lines[at + 1..] {
        if line.is_empty() {
            in_list = false;
        } else if line.starts_with("echo ") {
            numbers.push(hint(line));
        } else if in_list {
            match name_in(line) {
                Some(label) => named.push((label, String::new())),
                None => {
                    if let Some((_, about)) = named.last_mut() {
                        *about = line.trim().into();
                    }
                }
            }
        }
    }
    if named.len() != numbers.len() {
        named = vec![Default::default(); numbers.len()]; // better without names than with those of others
    }
    let all = named.into_iter().zip(numbers).filter_map(|((label, about), numbers)| {
        let (start, size) = numbers?;
        Some(Found { start, size, label, about })
    });
    Some(all.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_photorec_is_told() {
        assert_eq!(
            wishes(&["documents"], true).unwrap(),
            "partition_none,fileopt,everything,disable,doc,enable,zip,enable,pdf,enable,freespace,search"
        );
        let two = wishes(&["videos", "music"], false).unwrap();
        assert_eq!((two.matches("mov,enable").count(), two.ends_with("wholespace,search")), (1, true), "each only once");
        assert_eq!(wishes(&[EVERYTHING], false).unwrap(), "partition_none,fileopt,everything,enable,wholespace,search");
        assert_eq!(wishes(&[], false), None);
        assert_eq!(wishes(&["pictures", "x,search"], false), None);
    }

    const LOG: &str = "Results
   P Linux filesys. data         2048     104447     102400 [old]

Current partition structure:

Results
   * Linux                    0  32 33     6 127 57     102400 [one]
     ext4 blocksize=4096 Large_file Sparse_SB, 52 MB / 50 MiB
     FAT32                    6 127 58    19  63 44     204800 [NO NAME]
     FAT32, blocksize=512, 104 MB / 100 MiB
   P MS Data                   309248     411647     102400 [Basic data] [a [b]

Hint for advanced users: dmsetup may be used if you prefer to avoid rewriting the partition table for the moment:
echo \"0 102400 linear /dev/sdb 2048\" | dmsetup create test0
echo \"0 204800 linear /dev/sdb 104448\" | dmsetup create test1
echo \"0 102400 linear /dev/sdb 309248\" | dmsetup create test2

interface_write()
 1 * Linux                    0  32 33     6 127 57     102400 [one]
";

    #[test]
    fn what_testdisk_has_found() {
        let all = found(LOG).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(
            all[0],
            Found { start: 1 << 20, size: 50 << 20, label: "one".into(), about: "ext4 blocksize=4096 Large_file Sparse_SB, 52 MB / 50 MiB".into() }
        );
        assert_eq!((all[1].start, all[1].label.as_str(), all[1].about.as_str()), (51 << 20, "NO NAME", "FAT32, blocksize=512, 104 MB / 100 MiB"));
        assert_eq!((all[2].label.as_str(), all[2].about.as_str()), ("a [b", ""));
        assert!(all[1].overlaps(52 << 20, 1) && !all[1].overlaps(151 << 20, 9) && !all[1].overlaps(0, 51 << 20));
        assert_eq!(found("Results\n\ninterface_write()\n"), Some(vec![]));
        assert_eq!(found("Analyse cylinder 1/2\n"), None);
        let more = LOG.replace("     FAT32, blocksize=512, 104 MB / 100 MiB\n", "   P something 1 2 3\n");
        assert_eq!(found(&more).unwrap().iter().map(|f| f.label.as_str()).collect::<Vec<_>>(), ["", "", ""], "nobody knows which is which");
    }
}
