// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What tools for AppImages ask the file for: its options that begin with "--appimage-".

use std::fs::{self, File};
use std::io::{self, BufReader, ErrorKind, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use backhand::{FilesystemReader, InnerNode};
use crew::appimage;
use crew::pc::Pc;

const HELP: &str = "\
This AppImage runs without being mounted, so it needs no FUSE. Options for the file itself:

  --appimage-extract [<pattern>]   unpack it into the folder squashfs-root, or only what fits the pattern
  --appimage-offset                print where the file system in it begins
  --appimage-help                  show this text";
const FOLDER: &str = "squashfs-root";

/// None: this isn't a question about the file.
pub fn asked(pc: &Pc, options: &[&str]) -> Option<ExitCode> {
    let first = options.first().filter(|o| o.starts_with("--appimage-"))?;
    let Some(app) = pc.env_path("APPIMAGE") else {
        eprintln!("This isn't running as an AppImage.");
        return Some(ExitCode::FAILURE);
    };
    let done = match (*first, &options[1..]) {
        ("--appimage-help", []) => {
            println!("{HELP}");
            Ok(())
        }
        ("--appimage-offset", []) => File::open(&app).and_then(|file| appimage::offset(&file)).map(|at| println!("{at}")),
        ("--appimage-extract", [] | [_]) => extract(&app, Path::new("."), options.get(1).copied()),
        // there is no signature and no address for updates in it
        ("--appimage-signature" | "--appimage-updateinformation" | "--appimage-updateinfo", []) => Ok(()),
        _ => {
            eprintln!("Unknown option: {}\n\n{HELP}", options.join(" "));
            return Some(ExitCode::from(2));
        }
    };
    Some(done.map_or_else(
        |e| {
            eprintln!("That didn't work: {e}");
            ExitCode::FAILURE
        },
        |()| ExitCode::SUCCESS,
    ))
}

/// Does the path fit, or a folder that it is in? As with file names in a terminal, * and ? don't go across a slash.
fn fits(pattern: &str, path: &str) -> bool {
    fn part(pattern: &[u8], path: &[u8]) -> bool {
        match (pattern.first(), path.first()) {
            (None, None | Some(b'/')) => true,
            (Some(b'*'), next) => part(&pattern[1..], path) || next.is_some_and(|c| *c != b'/') && part(pattern, &path[1..]),
            (Some(b'?'), Some(c)) if *c != b'/' => part(&pattern[1..], &path[1..]),
            (Some(a), Some(b)) if a == b => part(&pattern[1..], &path[1..]),
            _ => false,
        }
    }
    part(pattern.trim_start_matches("./").as_bytes(), path.as_bytes())
}

/// Unpacks into a new folder. One that is there already has to be the user's own.
fn extract(app: &Path, to: &Path, pattern: Option<&str>) -> io::Result<()> {
    let mut file = File::open(app)?;
    let at = appimage::offset(&file)?;
    file.seek(SeekFrom::Start(0))?;
    let broken = |e: backhand::BackhandError| io::Error::new(ErrorKind::InvalidData, e.to_string());
    let system = FilesystemReader::from_reader_with_offset(BufReader::new(file), at).map_err(broken)?;
    let root = to.join(FOLDER);
    let folder = |path: &Path| match fs::DirBuilder::new().mode(0o755).create(path) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists && path.symlink_metadata().is_ok_and(|m| m.is_dir()) => Ok(()),
        other => other,
    };
    folder(&root)?;
    if root.symlink_metadata()?.uid() != nix::unistd::geteuid().as_raw() {
        return Err(io::Error::new(ErrorKind::PermissionDenied, format!("the folder {FOLDER} belongs to another account")));
    }
    for node in system.files() {
        let inside: PathBuf = node.fullpath.components().filter(|c| matches!(c, Component::Normal(_))).collect();
        let name = inside.to_string_lossy();
        if name.is_empty() || pattern.is_some_and(|p| !fits(p, &name)) {
            continue;
        }
        let path = root.join(&inside);
        for above in inside.ancestors().skip(1).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>().into_iter().rev() {
            folder(&root.join(above))?;
        }
        let fresh = || match fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        match &node.inner {
            InnerNode::Dir(_) => folder(&path)?,
            InnerNode::File(data) => {
                fresh()?;
                let mode = u32::from(node.header.permissions) & 0o755;
                let mut out = fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&path)?;
                io::copy(&mut system.file(data).reader(), &mut out)?;
            }
            InnerNode::Symlink(link) => {
                fresh()?;
                symlink(&link.link, &path)?;
            }
            _ => continue, // the file has nothing else in it
        }
        let _ = writeln!(io::stdout(), "{FOLDER}/{name}"); // nobody has to read it to the end
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use backhand::compression::Compressor;
    use backhand::{FilesystemCompressor, FilesystemWriter, NodeHeader};

    use super::*;

    /// A small AppImage: something that looks like a program, and the file system behind it.
    fn small(path: &Path) {
        let mut all = vec![0; 200];
        all[..5].copy_from_slice(b"\x7fELF\x02");
        all[8..11].copy_from_slice(&appimage::SIGN);
        all[40] = 200;
        let mut system = FilesystemWriter::default();
        system.set_compressor(FilesystemCompressor::new(Compressor::Gzip, None).unwrap());
        let node = |permissions: u16| NodeHeader { permissions, ..NodeHeader::default() };
        system.push_file(Cursor::new("run"), "AppRun", node(0o4777)).unwrap();
        system.push_dir_all("usr/share", node(0o755)).unwrap();
        system.push_file(Cursor::new("entry"), "usr/share/a.desktop", node(0o644)).unwrap();
        system.push_symlink("usr/share/a.desktop", "a.desktop", node(0o777)).unwrap();
        let mut out = Cursor::new(vec![]);
        system.write(&mut out).unwrap();
        all.extend(out.into_inner());
        fs::write(path, all).unwrap();
    }

    #[test]
    fn unpacking() {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("app");
        small(&app);
        let to = |name: &str| {
            let path = folder.path().join(name);
            fs::create_dir_all(&path).unwrap();
            path
        };
        let all = to("all");
        extract(&app, &all, None).unwrap();
        extract(&app, &all, None).unwrap(); // once more, over what is there
        let run = all.join("squashfs-root/AppRun");
        assert_eq!((fs::read_to_string(&run).unwrap(), run.metadata().unwrap().mode() & 0o7777 & !0o022), ("run".into(), 0o755));
        assert_eq!(fs::read_link(all.join("squashfs-root/a.desktop")).unwrap(), Path::new("usr/share/a.desktop"));
        assert_eq!(fs::read_to_string(all.join("squashfs-root/a.desktop")).unwrap(), "entry");
        let some = to("some");
        extract(&app, &some, Some("usr/*/a*")).unwrap();
        assert!(some.join("squashfs-root/usr/share/a.desktop").exists() && !some.join("squashfs-root/AppRun").exists());
        // a link in the way leads nowhere else
        let (trap, other) = (to("trap/squashfs-root"), to("other"));
        symlink(&other, trap.join("usr")).unwrap();
        assert!(extract(&app, trap.parent().unwrap(), None).is_err());
        let trap = to("trap2");
        symlink(&other, trap.join("squashfs-root")).unwrap();
        assert!(extract(&app, &trap, None).is_err());
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
        // a file that isn't one
        fs::write(&app, "nothing").unwrap();
        assert!(extract(&app, &to("none"), None).is_err());
    }

    #[test]
    fn patterns() {
        for (pattern, path, wanted) in [
            ("*.desktop", "tux-crew.desktop", true),
            ("*.desktop", "usr/share/x.desktop", false),
            ("usr", "usr/share/x.desktop", true),
            ("usr/*/x*", "usr/share/x.desktop", true),
            (".DirIcon", ".DirIcon", true),
            ("./AppRun", "AppRun", true),
            ("App", "AppRun", false),
            ("App?un", "AppRun", true),
            ("*", "usr/share", true),
            ("", "AppRun", false),
        ] {
            assert_eq!(fits(pattern, path), wanted, "{pattern} {path}");
        }
    }
}
