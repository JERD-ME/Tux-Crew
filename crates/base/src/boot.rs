// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The installed kernels and which one starts when nobody chooses. Only reads. Some of the files are for the administrator only, so the admin
//! helper asks this as well.

use std::fs;
use std::path::PathBuf;

use crate::pc::Pc;
use crate::system;
use crate::text::Version;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Kernel {
    pub version: String,
    /// What Arch and its relatives call it, such as "linux-lts". Others leave this empty.
    pub name: String,
    pub running: bool,
}

/// The folder with the parts of each kernel.
pub fn modules_folder(pc: &Pc) -> Option<PathBuf> {
    ["/usr/lib/modules", "/lib/modules"].map(|p| pc.path(p)).into_iter().find(|p| p.is_dir())
}

/// The installed kernels, the newest first. What an update removed can leave an empty folder behind, which doesn't count.
pub fn kernels(pc: &Pc) -> Vec<Kernel> {
    let now = system::kernel(pc);
    let folders = modules_folder(pc).map(|base| crate::pc::in_folder(&base)).unwrap_or_default();
    let known = folders.into_iter().filter(|folder| folder.join("modules.dep").is_file()).filter_map(|folder| {
        let version = folder.file_name()?.to_str()?.to_string();
        let name = std::fs::read_to_string(folder.join("pkgbase")).unwrap_or_default().trim().to_string();
        Some(Kernel { running: version == now, version, name })
    });
    let mut all: Vec<Kernel> = known.collect();
    all.sort_by_key(|k| std::cmp::Reverse(Version::of(&k.version)));
    all
}

/// The kernel that a boot loader means with the name of a file or an entry.
fn meant(words: &str, kernels: &[Kernel]) -> Option<String> {
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    // "6.1.2" is not in "16.1.2" or "6.1.20"
    let named = |version: &str| {
        words.match_indices(version).any(|(at, _)| !digit(words[..at].chars().next_back()) && !digit(words[at + version.len()..].chars().next()))
    };
    let by_version = kernels.iter().filter(|k| named(&k.version)).max_by_key(|k| k.version.len());
    let file = |k: &&Kernel| {
        let image = format!("vmlinuz-{}", k.name);
        !k.name.is_empty() && words.split(|c: char| c.is_whitespace() || c == '/').any(|word| word == image)
    };
    by_version.or_else(|| kernels.iter().find(file)).map(|k| k.version.clone())
}

/// What the boot loader says about itself, on PCs with UEFI: "systemd-boot 258", "GRUB 2.12".
pub fn loader(pc: &Pc) -> Option<String> {
    let files = pc.list("/sys/firmware/efi/efivars");
    let file = files.iter().find(|f| f.file_name().is_some_and(|name| name.to_string_lossy().starts_with("LoaderInfo-")));
    let said = file.and_then(|f| std::fs::read(f).ok()).map(|raw| {
        let letters: Vec<u16> = raw.get(4..).unwrap_or_default().chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&letters).trim_end_matches('\0').trim().to_string()
    });
    let clean = |text: &String| !text.is_empty() && !text.contains(|c: char| c.is_control());
    said.filter(clean).or_else(|| {
        let places = [
            ("GRUB", ["/boot/grub2/grub.cfg", "/boot/grub/grub.cfg", "/etc/default/grub"].as_slice()),
            ("Limine", ["/boot/limine.conf", "/boot/limine/limine.conf", "/etc/default/limine"].as_slice()),
        ];
        places.iter().find(|(_, files)| files.iter().any(|f| pc.exists(f))).map(|(name, _)| name.to_string())
    })
}

/// The kernel that starts when nobody chooses another one. None when it can't be told.
pub fn default_kernel(pc: &Pc) -> Option<String> {
    let kernels = kernels(pc);
    if loader(pc).is_some_and(|name| name.starts_with("systemd-boot")) {
        return of_systemd_boot(&pc.run_for(20.0, ["bootctl", "list", "--no-pager"]).1, &kernels);
    }
    if pc.have("grubby") {
        let (code, path) = pc.run_for(20.0, ["grubby", "--default-kernel"]);
        return (code == 0).then(|| meant(&path, &kernels)).flatten();
    }
    let menu = ["/boot/grub/grub.cfg", "/boot/grub2/grub.cfg"].iter().find_map(|file| pc.read(file))?;
    // what stands in the folder counts more, in the order of the names
    let more = pc.list("/etc/default/grub.d").into_iter().filter(|file| file.extension().is_some_and(|end| end == "cfg"));
    let settings = [pc.read("/etc/default/grub")].into_iter().chain(more.map(|file| fs::read_to_string(file).ok()));
    let set = setting(&settings.flatten().collect::<Vec<_>>().join("\n"), "GRUB_DEFAULT").unwrap_or_default();
    let wanted = if set == "saved" {
        let saved = ["/boot/grub/grubenv", "/boot/grub2/grubenv"].iter().find_map(|file| pc.read(file))?;
        setting(&saved, "saved_entry").unwrap_or_default()
    } else {
        set
    };
    meant(&of_grub(&menu, if wanted.is_empty() { "0" } else { &wanted })?, &kernels)
}

/// The value in a line such as NAME="value". The last one counts.
fn setting(text: &str, name: &str) -> Option<String> {
    let value = |line: &str| Some(line.trim().strip_prefix(name)?.strip_prefix('=')?.trim().trim_matches(['"', '\'']).to_string());
    text.lines().filter_map(value).next_back()
}

/// bootctl writes one block for each entry, and "(default)" behind the title of one.
fn of_systemd_boot(said: &str, kernels: &[Kernel]) -> Option<String> {
    let blocks: Vec<&str> = said.split("\n\n").collect();
    let field = |block: &str, name: &str| {
        block.lines().find_map(|line| Some(line.trim().strip_prefix(name)?.strip_prefix(": ")?.trim().to_string())).unwrap_or_default()
    };
    let entry = blocks.into_iter().find(|block| field(block, "title").contains("(default)"))?;
    ["linux", "version", "id", "title"].iter().find_map(|name| meant(&field(entry, name), kernels))
}

/// The kernel's file in the entry of GRUB's menu with this number, name or id. "1>2" is an entry in a submenu.
fn of_grub(menu: &str, wanted: &str) -> Option<String> {
    struct Level {
        /// Is this the entry, or a menu on the way to it?
        fits: bool,
        entry: bool,
        next: usize,
    }
    let wanted: Vec<&str> = wanted.split('>').collect();
    let mut levels = vec![Level { fits: true, entry: false, next: 0 }];
    for line in menu.lines().map(str::trim) {
        let kind = line.split_whitespace().next().unwrap_or_default();
        if line == "}" {
            if levels.len() > 1 {
                levels.pop();
            }
        } else if line.ends_with('{') {
            let depth = levels.len() - 1;
            let above = levels.last_mut()?;
            let is_menu = matches!(kind, "menuentry" | "submenu");
            let place = above.next.to_string();
            above.next += usize::from(is_menu);
            let quoted: Vec<&str> = line.split(['\'', '"']).skip(1).step_by(2).collect();
            let id = quoted.last().filter(|_| line.contains("menuentry_id_option") || line.contains("--id"));
            let names = [Some(place.as_str()), quoted.first().copied(), id.copied()];
            let fits = is_menu && above.fits && wanted.get(depth).is_some_and(|want| names.contains(&Some(want)));
            let entry = kind == "menuentry" && depth + 1 == wanted.len();
            levels.push(Level { fits, entry, next: 0 });
        } else if kind.starts_with("linux") && levels.last().is_some_and(|l| l.fits && l.entry) {
            return line.split_whitespace().nth(1).map(String::from);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const UBUNTU: &str = "function gfxmode {\n\tset gfxpayload=\"${1}\"\n}\n\
        menuentry 'Ubuntu' --class ubuntu $menuentry_id_option 'gnulinux-simple-1' {\n\tinsmod gzio\n\tif [ x$grub_platform = xxen ]; then insmod xzio; fi\n\
        \tlinux\t/boot/vmlinuz-6.17.0-8-generic root=UUID=1 ro quiet\n}\n\
        submenu 'Advanced options for Ubuntu' $menuentry_id_option 'gnulinux-advanced-1' {\n\
        \tmenuentry 'Ubuntu, with Linux 6.17.0-8-generic' $menuentry_id_option 'gnulinux-6.17.0-8-generic-advanced-1' {\n\
        \t\tlinux\t/boot/vmlinuz-6.17.0-8-generic root=UUID=1 ro quiet\n\t}\n\
        \tmenuentry 'Ubuntu, with Linux 6.17.0-7-generic' $menuentry_id_option 'gnulinux-6.17.0-7-generic-advanced-1' {\n\
        \t\tlinux\t/boot/vmlinuz-6.17.0-7-generic root=UUID=1 ro quiet\n\t}\n}\n";

    struct Made {
        _folder: tempfile::TempDir,
        pc: Pc,
    }

    /// A PC with these kernels, the first of them running, and these answers.
    fn made(kernels: &[(&str, &str)], answers: &'static [(&'static str, &'static str)]) -> Made {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).answers(move |cmd| {
            answers.iter().find(|(name, _)| *name == cmd[0]).map(|(_, out)| (0, if cmd.len() > 1 { out.to_string() } else { String::new() }))
        });
        for (version, name) in kernels {
            pc.put(&format!("/usr/lib/modules/{version}/modules.dep"), "");
            if !name.is_empty() {
                pc.put(&format!("/usr/lib/modules/{version}/pkgbase"), format!("{name}\n"));
            }
        }
        pc.put("/proc/sys/kernel/osrelease", kernels[0].0);
        Made { _folder: folder, pc }
    }

    #[test]
    fn the_newest_first_and_no_empty_folders() {
        let m = made(&[("6.9.12-200.fc45.x86_64", ""), ("6.17.1-300.fc45.x86_64", "")], &[]);
        std::fs::create_dir_all(m.pc.path("/usr/lib/modules/6.8.1-100.fc45.x86_64/extra")).unwrap();
        let all: Vec<(String, bool)> = kernels(&m.pc).into_iter().map(|k| (k.version, k.running)).collect();
        assert_eq!(all, [("6.17.1-300.fc45.x86_64".into(), false), ("6.9.12-200.fc45.x86_64".into(), true)]);
        assert_eq!(default_kernel(&m.pc), None);
    }

    #[test]
    fn fedora_asks_grubby() {
        let kernels = [("6.17.1-300.fc45.x86_64", ""), ("6.17.10-300.fc45.x86_64", "")];
        let m = made(&kernels, &[("grubby", "/boot/vmlinuz-6.17.1-300.fc45.x86_64")]);
        assert_eq!(default_kernel(&m.pc).as_deref(), Some("6.17.1-300.fc45.x86_64"));
    }

    #[test]
    fn grubs_own_menu() {
        let m = made(&[("6.17.0-7-generic", ""), ("6.17.0-8-generic", "")], &[]);
        m.pc.put("/boot/grub/grub.cfg", UBUNTU);
        assert_eq!(loader(&m.pc).as_deref(), Some("GRUB"));
        for (set, saved, want) in [
            ("0", "", "8"),
            ("\"1>1\"", "", "7"),
            ("saved", "saved_entry=gnulinux-advanced-1>gnulinux-6.17.0-7-generic-advanced-1\n", "7"),
            ("saved", "saved_entry=Ubuntu\n", "8"),
            ("saved", "saved_entry=\n", "8"),
        ] {
            m.pc.put("/etc/default/grub", format!("GRUB_DEFAULT=0\nGRUB_DEFAULT={set}\nGRUB_TIMEOUT=5\n"));
            m.pc.put("/boot/grub/grubenv", format!("# GRUB Environment Block\n{saved}####"));
            assert_eq!(default_kernel(&m.pc), Some(format!("6.17.0-{want}-generic")), "{set} {saved}");
        }
        // Ubuntu's cloud images have files in this folder
        m.pc.put("/etc/default/grub", "GRUB_DEFAULT=0\n");
        m.pc.put("/etc/default/grub.d/50-old.cfg", "GRUB_DEFAULT=\"1>1\"\n");
        m.pc.put("/etc/default/grub.d/60-note.txt", "GRUB_DEFAULT=0\n");
        assert_eq!(default_kernel(&m.pc).as_deref(), Some("6.17.0-7-generic"));
        m.pc.put("/etc/default/grub.d/50-old.cfg", "GRUB_TIMEOUT=1\n");
        // an entry that isn't there, a menu instead of an entry
        for set in ["7", "1", "gone"] {
            m.pc.put("/etc/default/grub", format!("GRUB_DEFAULT={set}\n"));
            assert_eq!(default_kernel(&m.pc), None, "{set}");
        }
    }

    #[test]
    fn systemd_boot_says_which_is_the_default() {
        const SAID: &str = "         type: Boot Loader Specification Type #1 (.conf)\n        title: Arch Linux (selected)\n           id: arch.conf\n        \
            linux: /boot//vmlinuz-linux\n\n         type: Boot Loader Specification Type #1 (.conf)\n        title: Arch Linux LTS (default)\n           \
            id: arch-lts.conf\n        linux: /boot//vmlinuz-linux-lts\n";
        let m = made(&[("6.17.1-arch1-1", "linux"), ("6.12.50-1-lts", "linux-lts")], &[("bootctl", SAID)]);
        let name: Vec<u8> = "systemd-boot 258\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        m.pc.put("/sys/firmware/efi/efivars/LoaderInfo-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f", [vec![6, 0, 0, 0], name].concat());
        assert_eq!(loader(&m.pc).as_deref(), Some("systemd-boot 258"));
        assert_eq!(default_kernel(&m.pc).as_deref(), Some("6.12.50-1-lts"));
    }
}
