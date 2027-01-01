// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! ClamAV looking at files at the moment when somebody opens them. Its program for that, clamonacc, gets settings of its own from here, so that those of
//! the distribution stay as they are.

use crate::pc::Pc;

/// realtime on <tell or block> <folder in base64>... [not <folder in base64>...] | realtime off
pub const ACTION: &str = "realtime";
pub const PROGRAM: &str = "clamonacc";

pub const UNIT: &str = "tux-crew-realtime.service";
pub const FOLDER: &str = "/etc/tux-crew";
pub const FILE: &str = "realtime.conf";
/// What it found. Whoever turned it on can read this, too.
pub const LOG: &str = "/var/log/tux-crew/realtime.log";

/// The service that knows the viruses, as the distributions call it.
pub const SERVICES: [&str; 3] = ["clamav-daemon.service", "clamd@scan.service", "clamd.service"];
/// Its settings.
pub const SETTINGS: [&str; 3] = ["/etc/clamav/clamd.conf", "/etc/clamd.d/scan.conf", "/etc/clamd.conf"];

/// Larger files aren't looked at while somebody waits for them.
const LARGEST_MB: u64 = 50;

/// The settings of the service, and the file that they are from.
pub fn settings(pc: &Pc) -> Option<(&'static str, String)> {
    SETTINGS.iter().find_map(|path| Some((*path, pc.read(path)?)))
}

pub fn setting<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().filter_map(|line| line.trim().split_once(char::is_whitespace)).find(|(name, _)| *name == key).map(|(_, value)| value.trim())
}

/// Files with more MB than this aren't looked at. The service has a limit of its own, and takes what is larger for clean.
pub fn largest_mb(settings: &str) -> u64 {
    let limit = setting(settings, "MaxFileSize").and_then(|size| {
        let end = size.find(|c: char| !c.is_ascii_digit()).unwrap_or(size.len());
        let unit = match &size[end..] {
            "" => 1,
            "k" | "K" => 1 << 10,
            "m" | "M" => 1 << 20,
            _ => return None,
        };
        Some((size[..end].parse::<u64>().ok()? * unit) >> 20)
    });
    // 0: it has none
    limit.filter(|limit| *limit > 0).map_or(LARGEST_MB, |limit| limit.min(LARGEST_MB))
}

/// What is set up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Setup {
    pub folders: Vec<String>,
    pub without: Vec<String>,
    /// A file with a virus can't be opened. Otherwise it is only reported.
    pub blocks: bool,
}

impl Setup {
    pub fn of(text: &str) -> Setup {
        let mut all = Setup::default();
        for (key, value) in text.lines().filter_map(|line| line.trim().split_once(char::is_whitespace)) {
            let value = value.trim().trim_matches('"');
            match key {
                "OnAccessIncludePath" => all.folders.push(value.into()),
                "OnAccessExcludePath" => all.without.push(value.into()),
                "OnAccessPrevention" => all.blocks = value == "yes",
                _ => {}
            }
        }
        all
    }

    /// None: it was never set up, or was turned off.
    pub fn read(pc: &Pc) -> Option<Setup> {
        Some(Setup::of(&pc.read(format!("{FOLDER}/{FILE}"))?)).filter(|setup| !setup.folders.is_empty())
    }
}

/// Can it look after this folder? Everything at once would slow the PC down until nothing works, and some places aren't files at all.
pub fn can_watch(path: &str) -> bool {
    let sound = path.starts_with('/') && path.len() <= 1000 && !path.chars().any(|c| c.is_control() || c == '"');
    let path = path.trim_end_matches('/');
    let below = |top: &str| path.strip_prefix(top).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    sound
        && !path.contains("//")
        && !["/proc", "/sys", "/dev", "/run", "/usr", "/lib", "/lib64", "/bin", "/sbin", "/boot", "/etc"].iter().any(|top| below(top))
        && !["", "/var", "/home", "/var/lib"].contains(&path)
        && !path.split('/').any(|part| part == "." || part == "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_set_up() {
        let text = "# x\nLocalSocket /run/x\nOnAccessPrevention yes\nOnAccessIncludePath \"/home/alex/My files\"\nOnAccessIncludePath /srv\nOnAccessExcludePath /srv/q\n";
        let want = Setup { folders: vec!["/home/alex/My files".into(), "/srv".into()], without: vec!["/srv/q".into()], blocks: true };
        assert_eq!(Setup::of(text), want);
        assert_eq!(Setup::of(""), Setup::default());
    }

    #[test]
    fn large_files() {
        for (text, want) in [
            ("", 50),
            ("MaxFileSize 25M\n", 25),
            ("#MaxFileSize 1M\nMaxFileSize 26214400", 25),
            ("MaxFileSize 0", 50),
            ("MaxFileSize 400M", 50),
            ("MaxFileSize x", 50),
        ] {
            assert_eq!(largest_mb(text), want, "{text}");
        }
    }

    #[test]
    fn folders() {
        assert!(["/home/alex", "/home/alex/Downloads/", "/srv/a b", "/tmp", "/mnt/x", "/run2"].iter().all(|path| can_watch(path)));
        assert!(
            ![
                "",
                "/",
                "x",
                "/home",
                "/usr/bin",
                "/proc",
                "/etc/",
                "/a\nb",
                "/a\"b",
                "/srv/../etc",
                "/run/media/x",
                "/.",
                "//usr",
                "/./etc",
                "/home/."
            ]
            .iter()
            .any(|path| can_watch(path))
        );
    }
}
