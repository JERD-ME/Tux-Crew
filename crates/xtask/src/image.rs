// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The AppImages, one for each kind of processor: the program, and behind it the usual folder of an AppImage in a squashfs, for the tools that look into it.
//! The same source, the same tools and the same SOURCE_DATE_EPOCH give the same file, whatever the folder.

use std::fs::{self, File};
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use backhand::compression::Compressor;
use backhand::{FilesystemCompressor, FilesystemWriter, NodeHeader};
use sha2::{Digest, Sha256};

use crew::names;

use crate::{Result, licenses, root, run};

/// Each of them gets a file of its own.
pub const PROCESSORS: [&str; 2] = ["x86_64", "aarch64"];
/// The oldest glibc that it runs with. Every distribution that is still looked after has a newer one.
const GLIBC: (u32, u32) = (2, 28);
/// ARM computers can have pages of memory of up to this size, and don't start a program that was made for smaller ones.
const LARGEST_PAGE: u64 = 1 << 16;
const DESKTOP: &str = "\
[Desktop Entry]
Type=Application
Name=Tux Crew
Comment=Check-ups, updates and cleanup
Exec=AppRun
Icon=tux-crew
Terminal=false
Categories=System;
StartupWMClass=tux-crew
";

/// The name of the file. The app looks for its own kind of processor in it when it updates itself.
fn name(processor: &str) -> String {
    format!("Tux_Crew-{processor}.AppImage")
}

pub fn build(processors: &[&str]) -> Result<()> {
    let when = match std::env::var("SOURCE_DATE_EPOCH") {
        Ok(text) => text.parse::<u32>()?,
        Err(_) => u32::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / 60 * 60)?,
    };
    let dist = root().join("dist");
    fs::create_dir_all(&dist)?;
    for processor in processors {
        println!("For {processor}");
        let whole = appimage(processor, when).map_err(|e| format!("For {processor}: {e}"))?;
        let name = name(processor);
        let file = dist.join(&name);
        let _ = fs::remove_file(&file); // it may be running
        fs::write(&file, &whole)?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
        if crew::appimage::offset(&File::open(&file)?)? != whole_program_size(&whole)? {
            return Err("The file system doesn't begin where tools look for it".into());
        }
        println!("{}  {}  {:.1} MB, built {}", sum(&whole), file.display(), whole.len() as f64 / 1e6, day_and_time(when));
    }
    fs::write(dist.join("SHA256SUMS"), sums(&dist)?)?;
    Ok(())
}

/// The checksums of all the files there, also of one for another processor that wasn't built now.
fn sums(dist: &Path) -> Result<String> {
    let mut sums = String::new();
    for processor in PROCESSORS {
        let name = name(processor);
        if let Ok(whole) = fs::read(dist.join(&name)) {
            sums += &format!("{}  {name}\n", sum(&whole));
        }
    }
    Ok(sums)
}

fn sum(whole: &[u8]) -> String {
    Sha256::digest(whole).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The whole file for this kind of processor.
fn appimage(processor: &str, when: u32) -> Result<Vec<u8>> {
    let root = root();
    let work = root.join("target/appimage").join(processor);
    fs::create_dir_all(&work)?;
    // the folders of this PC are nobody's business, and would make every build another one
    let cargo_home = std::env::var("CARGO_HOME").or_else(|_| std::env::var("HOME").map(|home| home + "/.cargo"))?;
    // with this sign between them, the folders can have blanks in their names
    let flags = format!("--remap-path-prefix={}=/src\x1f--remap-path-prefix={cargo_home}=/cargo", root.display());
    let cargo = |words: &[&str]| {
        let mut command = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
        command.args(words).arg("--locked");
        command
            .env("CARGO_ENCODED_RUSTFLAGS", &flags)
            .env("SOURCE_DATE_EPOCH", when.to_string())
            .env("CREW_BUILD", day_and_time(when))
            .env("CARGO_INCREMENTAL", "0");
        command
    };

    println!("The admin helper");
    let target = format!("{processor}-unknown-linux-musl");
    // the C compiler of this PC makes programs for its own kind of processor only
    let how = if processor == std::env::consts::ARCH { "build" } else { "zigbuild" };
    run(&mut cargo(&[how, "-p", "crew-helper", "--profile", "helper", "--target", &target]))?;
    let helper = root.join(format!("target/{target}/helper/crew-helper"));
    println!("The licenses of all libraries");
    let texts = work.join("licenses.txt");
    let target = format!("{processor}-unknown-linux-gnu");
    fs::write(&texts, licenses::collect(&target)?)?;
    println!("The app");
    let mut app = cargo(&["zigbuild", "-p", "tux-crew", "--release", "--target", &format!("{target}.{}.{}", GLIBC.0, GLIBC.1)]);
    run(app.env("TUX_CREW_HELPER", &helper).env("TUX_CREW_LICENSES", &texts))?;
    let program = fs::read(root.join(format!("target/{target}/release/tux-crew")))?;
    let helper = fs::read(&helper)?;
    // the program holds the helper as well, but the name in the message says which of them it is
    let private = private(&[&root.display().to_string(), &cargo_home]);
    for (name, data) in [("the program", &program), ("the admin helper", &helper), ("the licenses", &fs::read(&texts)?)] {
        nothing_private(data, &private).map_err(|e| format!("In {name}: {e}"))?;
    }
    check(&program)?;
    for (name, data) in [("the program", &program), ("the admin helper", &helper)] {
        made_for(data, processor).map_err(|e| format!("{name}: {e}"))?;
    }

    println!("The AppImage");
    let mut whole = program.clone();
    whole[8..11].copy_from_slice(&crew::appimage::SIGN);
    whole.extend(folder(program, &root, &texts, when)?);
    Ok(whole)
}

/// Where the squashfs really is.
fn whole_program_size(whole: &[u8]) -> Result<u64> {
    let at = (0..whole.len() - 4).rev().find(|n| whole[*n..*n + 4] == *b"hsqs" && whole[*n + 28..*n + 32] == [4, 0, 0, 0]);
    Ok(at.ok_or("There is no file system in it")? as u64)
}

/// Such as "2026-05-01 10:00 UTC".
fn day_and_time(when: u32) -> String {
    let (days, rest) = (i64::from(when / 86400), when % 86400);
    // the calendar begins in March, so that the day more of a leap year is the last one
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let part = (5 * day_of_year + 2) / 153;
    let (day, month) = (day_of_year - (153 * part + 2) / 5 + 1, if part < 10 { part + 3 } else { part - 9 });
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rest / 3600, rest % 3600 / 60)
}

/// The folders of this PC and of whoever builds it.
fn private(more: &[&str]) -> Vec<String> {
    let set = |name: &str| std::env::var(name).unwrap_or_default();
    let mut all: Vec<String> = ["HOME", "RUSTUP_HOME", "CARGO_TARGET_DIR", "TMPDIR"].map(set).into();
    all.extend(more.iter().map(|one| one.to_string()));
    all.extend([set("USER"), set("LOGNAME")].iter().filter(|name| !name.is_empty() && *name != "root").map(|name| format!("/home/{name}")));
    // the shortest ones are folders of every PC
    all.retain(|path| path.starts_with('/') && path.len() > 5 && path != "/root");
    all
}

/// Nothing of this PC may be in what everybody gets.
fn nothing_private(data: &[u8], private: &[String]) -> Result<()> {
    for name in private {
        if let Some(at) = data.windows(name.len()).position(|w| w == name.as_bytes()) {
            let around = String::from_utf8_lossy(&data[at.saturating_sub(40)..(at + 120).min(data.len())]).into_owned();
            return Err(format!("{name} is still named: {around:?}").into());
        }
    }
    Ok(())
}

/// Nothing that an older system doesn't have.
fn check(program: &[u8]) -> Result<()> {
    let places = |what: &[u8]| program.windows(what.len()).enumerate().filter(|(_, w)| *w == what).map(|(n, _)| n).collect::<Vec<_>>();
    let newest = places(b"GLIBC_2.").into_iter().filter_map(|at| {
        let digits: String = program[at + 8..].iter().take_while(|c| c.is_ascii_digit()).map(|c| char::from(*c)).collect();
        digits.parse::<u32>().ok()
    });
    match newest.max() {
        Some(needs) if needs <= GLIBC.1 => Ok(()),
        found => Err(format!("It needs glibc 2.{found:?}").into()),
    }
}

/// Is this a program for that kind of processor, and does it start whatever the size of its pages of memory is?
fn made_for(program: &[u8], processor: &str) -> Result<()> {
    let number = |at: usize, long: usize| -> Option<u64> {
        let bytes = program.get(at..at.checked_add(long)?)?;
        Some(bytes.iter().rev().fold(0, |sum, byte| sum << 8 | u64::from(*byte)))
    };
    let kind = match processor {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => return Err("nobody knows this processor".into()),
    };
    if number(18, 2) != Some(kind) {
        return Err(format!("it isn't for {processor}").into());
    }
    let (table, size, many) = (number(32, 8), number(54, 2), number(56, 2));
    let (Some(table), Some(size), Some(many)) = (table, size, many) else { return Err("it is cut off".into()) };
    for part in (0..many).map(|n| (table + n * size) as usize) {
        const LOADED: Option<u64> = Some(1);
        if number(part, 4) == LOADED && processor == "aarch64" && number(part + 48, 8).is_none_or(|page| page < LARGEST_PAGE) {
            return Err("it doesn't start where pages of memory are large".into());
        }
    }
    Ok(())
}

/// The usual folder of an AppImage, as a squashfs. gzip, because every tool can read that.
fn folder(program: Vec<u8>, root: &Path, licenses: &Path, when: u32) -> Result<Vec<u8>> {
    let mut system = FilesystemWriter::default();
    system.set_time(when);
    system.set_compressor(FilesystemCompressor::new(Compressor::Gzip, None)?);
    system.set_root_mode(0o755);
    system.set_only_root_id();
    let node = |mode: u16| NodeHeader { permissions: mode, uid: 0, gid: 0, mtime: when };
    let icon = fs::read(root.join("crates/tux-crew/art/icon.svg"))?;
    for folder in ["usr", "usr/share", "usr/share/applications", "usr/share/icons", "usr/share/icons/hicolor", "usr/share/icons/hicolor/scalable"] {
        system.push_dir(folder, node(0o755))?;
    }
    system.push_dir("usr/share/icons/hicolor/scalable/apps", node(0o755))?;
    let files: [(&str, u16, Vec<u8>); 6] = [
        ("AppRun", 0o755, program),
        ("tux-crew.desktop", 0o644, format!("{DESKTOP}X-AppImage-Version={}\n", names::VERSION).into()),
        ("tux-crew.svg", 0o644, icon.clone()),
        ("usr/share/icons/hicolor/scalable/apps/tux-crew.svg", 0o644, icon),
        ("LICENSE", 0o644, fs::read(root.join("LICENSE"))?),
        ("LICENSES-OF-LIBRARIES", 0o644, crate::licenses::as_text(&fs::read_to_string(licenses)?)?.into()),
    ];
    for (path, mode, data) in files {
        system.push_file(Cursor::new(data), path, node(mode))?;
    }
    system.push_symlink("tux-crew.svg", ".DirIcon", node(0o777))?;
    system.push_symlink("../../../tux-crew.desktop", "usr/share/applications/tux-crew.desktop", node(0o777))?;
    let mut out = Cursor::new(vec![]);
    system.write(&mut out)?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days() {
        for (when, text) in
            [(0, "1970-01-01 00:00"), (951_782_399, "2000-02-28 23:59"), (951_782_400, "2000-02-29 00:00"), (1_798_191_533, "2026-12-25 09:38")]
        {
            assert_eq!(day_and_time(when), format!("{text} UTC"));
        }
    }

    #[test]
    fn programs_for_the_right_processor() {
        let program = |kind: u8, page: u64| {
            let mut all = vec![0; 200];
            (all[18], all[32], all[54], all[56]) = (kind, 64, 56, 2);
            all[120] = 1; // the second part is one that is loaded
            all[168..176].copy_from_slice(&page.to_le_bytes());
            all
        };
        assert!(made_for(&program(62, 4096), "x86_64").is_ok() && made_for(&program(183, 65536), "aarch64").is_ok());
        let fails = |program: &[u8], processor: &str| made_for(program, processor).unwrap_err().to_string();
        assert_eq!(fails(&program(62, 65536), "aarch64"), "it isn't for aarch64");
        assert!(fails(&program(183, 4096), "aarch64").contains("large"));
        assert!(fails(&program(183, 65536)[..60], "x86_64").contains("isn't for") && fails(&[], "aarch64").contains("isn't for"));
        assert_eq!(name("aarch64"), "Tux_Crew-aarch64.AppImage");
    }

    #[test]
    fn the_checksums_name_each_file_that_is_there() {
        let dist = tempfile::tempdir().unwrap();
        fs::write(dist.path().join("Tux_Crew-aarch64.AppImage"), "x").unwrap();
        fs::write(dist.path().join("Other-x86_64.AppImage"), "y").unwrap();
        let x = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
        assert_eq!(sums(dist.path()).unwrap(), format!("{x}  Tux_Crew-aarch64.AppImage\n"));
        fs::write(dist.path().join("Tux_Crew-x86_64.AppImage"), "x").unwrap();
        assert_eq!(sums(dist.path()).unwrap(), format!("{x}  Tux_Crew-x86_64.AppImage\n{x}  Tux_Crew-aarch64.AppImage\n"));
    }

    #[test]
    fn what_may_not_be_in_it() {
        assert!(check(b"..GLIBC_2.17..GLIBC_2.28..").is_ok());
        assert!(check(b"..GLIBC_2.17..GLIBC_2.34..").is_err() && check(b"nothing").is_err());
        let mine = ["/home/x".to_string()];
        assert!(nothing_private(b"../src/a", &mine).is_ok() && nothing_private(b".../home/x/y", &mine).is_err());
    }
}
