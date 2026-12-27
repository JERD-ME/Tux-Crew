// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The one file that the app comes in. It is an AppImage, but it doesn't have to be mounted: the program stands at its front and has everything in it.
//! Behind it is a file system with the usual folder of an AppImage, for the tools that look for a menu entry and an icon there.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use crate::pc::Pc;

/// At this place in the file, it says that it is an AppImage of the second kind.
const SIGN_AT: std::ops::Range<usize> = 8..11;
pub const SIGN: [u8; 3] = *b"AI\x02";

/// Where the file system begins: right behind the last part of the program. Every tool for AppImages reckons like this.
pub fn offset(file: &File) -> io::Result<u64> {
    let mut head = [0; 64];
    file.read_exact_at(&mut head, 0)?;
    if head[..5] != *b"\x7fELF\x02" {
        return Err(ErrorKind::InvalidData.into());
    }
    let short = |at: usize| u64::from(u16::from_le_bytes([head[at], head[at + 1]]));
    let table = u64::from_le_bytes(head[40..48].try_into().unwrap_or_default());
    table.checked_add(short(58) * short(60)).ok_or(ErrorKind::InvalidData.into())
}

pub fn is_appimage(file: &File) -> bool {
    let (mut sign, mut start) = ([0; 3], [0; 4]);
    let there = |sign: &mut [u8], at: u64| file.read_exact_at(sign, at).is_ok();
    there(&mut sign, SIGN_AT.start as u64) && sign == SIGN && offset(file).is_ok_and(|at| there(&mut start, at)) && start == *b"hsqs"
}

/// Do both begin with the same program? The sign doesn't count: a tool can have taken it away.
fn same_program(one: &File, other: &File) -> bool {
    let start = |file: &File| -> io::Result<Vec<u8>> {
        let mut head = vec![0; 4096];
        file.read_exact_at(&mut head, 0)?;
        head[SIGN_AT].fill(0);
        Ok(head)
    };
    start(one).is_ok_and(|a| start(other).is_ok_and(|b| a == b))
}

/// The file that the user has, for the program that runs from `exe`. Usually that is the same one. When another tool opened the file or unpacked it,
/// its name is in the environment. A name that stands there only because the app was started from another AppImage doesn't count.
fn file_of(exe: &Path, named: &[PathBuf]) -> Option<PathBuf> {
    let me = File::open(exe).ok()?;
    if is_appimage(&me) {
        return Some(exe.into());
    }
    named.iter().find(|path| File::open(path).is_ok_and(|file| is_appimage(&file) && same_program(&me, &file))).cloned()
}

/// Puts the right name into APPIMAGE, where the rest of the app looks for it. Without one, the app runs unpacked or from its source.
pub fn known(pc: Pc) -> Pc {
    let named: Vec<PathBuf> = ["TARGET_APPIMAGE", "APPIMAGE"].iter().filter_map(|name| pc.env_path(name)).collect();
    let found = std::env::current_exe().ok().and_then(|exe| file_of(&exe, &named));
    pc.with_env("APPIMAGE", found.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// The smallest file that looks like a program, with this in its code, and something behind it.
    fn put(path: &Path, sign: &[u8], code: &[u8], behind: &[u8]) -> PathBuf {
        let mut all = vec![0; 5000];
        all[..5].copy_from_slice(b"\x7fELF\x02");
        all[SIGN_AT].copy_from_slice(sign);
        all[100..100 + code.len()].copy_from_slice(code);
        all[40..48].copy_from_slice(&4872_u64.to_le_bytes());
        all[58..60].copy_from_slice(&64_u16.to_le_bytes());
        all[60..62].copy_from_slice(&2_u16.to_le_bytes());
        all.extend(behind);
        fs::write(path, all).unwrap();
        path.into()
    }

    #[test]
    fn which_file_is_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        let app = put(&at("Tux Crew.AppImage"), &SIGN, b"mine", b"hsqs...");
        let other = put(&at("Terminal.AppImage"), &SIGN, b"theirs", b"hsqs...");
        let bare = put(&at("AppRun"), &[0; 3], b"mine", b"");
        let unsigned = put(&at("0001.AppImage"), &[0; 3], b"mine", b"hsqs...");
        assert_eq!(offset(&File::open(&app).unwrap()).unwrap(), 5000);
        assert_eq!(file_of(&app, std::slice::from_ref(&other)), Some(app.clone())); // started from a terminal that is an AppImage as well
        assert_eq!(file_of(&bare, &[other.clone(), app.clone()]), Some(app.clone())); // mounted by another tool
        assert_eq!(file_of(&unsigned, std::slice::from_ref(&app)), Some(app));
        assert_eq!(file_of(&bare, &[other, at("gone")]), None);
        fs::write(at("text"), "x").unwrap();
        assert!(offset(&File::open(at("text")).unwrap()).is_err());
    }
}
