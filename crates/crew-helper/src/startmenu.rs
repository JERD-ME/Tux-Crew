// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The menu at the start of the PC as Fedora has it: GRUB, with a small file for each kernel in /boot. /boot isn't part of the system that goes back,
//! so its kernels have to fit whichever system starts. One without its modules would start a system that finds no keyboard and no network.

use std::io;
use std::path::{Path, PathBuf};

use crew_base::boot::modules_folder;
use crew_base::goback::started_as;
use crew_base::system;
use crew_base::text::Version;

use crate::helper::Helper;
use crate::own::Own;

const FOLDER: &str = "/boot/loader/entries";
const END: &str = ".conf";
/// Behind the name of an entry that only the system that is kept can use. GRUB doesn't show it then.
const ASIDE: &str = ".conf.before";
/// The entry that starts the system that is kept. GRUB sorts by name, and the names of the others begin with a number or a small letter, which come
/// first.
const WAY_BACK: &str = "A-tux-crew-before";

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The name of its file without the end, by which GRUB remembers the default.
    pub id: String,
    pub version: String,
    /// Below /boot.
    image: PathBuf,
    start_disk: PathBuf,
    options: String,
    text: String,
}

/// The value of a line such as "version 7.2.11".
fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|line| Some(line.trim().strip_prefix(name)?.strip_prefix([' ', '\t'])?.trim()))
}

impl Entry {
    /// None: not one that this app can judge, such as the one for rescue.
    fn of(id: &str, text: String) -> Option<Entry> {
        let path = |value: &str| (value.starts_with('/') && !value.contains("..") && !value.contains(' ')).then(|| PathBuf::from(&value[1..]));
        let version = field(&text, "version")?.to_string();
        let harmless = |c: char| c.is_ascii_alphanumeric() || "._+~-".contains(c);
        let sound = version.starts_with(|c: char| c.is_ascii_digit()) && !version.starts_with("0-") && version.chars().all(harmless);
        // TuneD puts a word of its own behind the start disk, which GRUB fills in
        let (image, start_disk) = (path(field(&text, "linux")?)?, path(field(&text, "initrd")?.split_whitespace().next()?)?);
        let options = field(&text, "options")?.to_string();
        (sound && id != WAY_BACK).then(|| Entry { id: id.into(), version, image, start_disk, options, text })
    }

    /// Does this system have the modules of the kernel, and /boot the kernel itself?
    fn fits(&self, h: &Helper, system: &Path) -> bool {
        let boot = h.pc.path("/boot");
        let there = boot.join(&self.image).is_file() && boot.join(&self.start_disk).is_file();
        there && ["usr/lib/modules", "lib/modules"].iter().any(|f| system.join(f).join(&self.version).join("modules.dep").is_file())
    }
}

/// The system that is kept.
pub struct Kept<'a> {
    pub folder: &'a Path,
    pub name: &'a str,
    /// Its line in the menu.
    pub title: &'a str,
    /// The entry it used last.
    pub entry: &'a str,
}

pub struct Menu<'a> {
    h: &'a Helper,
    folder: Own,
}

impl<'a> Menu<'a> {
    /// The error is a sentence about what this app can't handle.
    pub fn open(h: &'a Helper, part: &str) -> Result<Menu<'a>, String> {
        let text = h.pc.read("/boot/grub2/grub.cfg").unwrap_or_default();
        let fits = text.contains("blscfg") && text.contains("${saved_entry}") && h.have("grub2-editenv");
        let folder = Own::open(&h.pc, FOLDER).ok().filter(|_| fits);
        let menu = Menu { h, folder: folder.ok_or("The menu at the start of this PC isn't set up the way Fedora does it.")? };
        match menu.entries(END).iter().find(|e| !started_as(&e.options, part)) {
            Some(e) => {
                Err(format!("The entry {} of the start menu doesn't name the part \"{part}\" of the disk, so it can't be told what it starts.", e.id))
            }
            None => Ok(menu),
        }
    }

    /// The newest first.
    fn entries(&self, end: &str) -> Vec<Entry> {
        let read = |name: String| Entry::of(name.strip_suffix(end)?, self.folder.read(&name).ok()?);
        let mut all: Vec<Entry> = self.folder.names().into_iter().filter_map(read).collect();
        all.sort_by_key(|e| std::cmp::Reverse(Version::of(&e.version)));
        all
    }

    /// Those in the menu, and those that were put aside and aren't back since.
    fn all(&self) -> Vec<Entry> {
        let shown = self.entries(END);
        let aside: Vec<Entry> = self.entries(ASIDE).into_iter().filter(|e| !shown.iter().any(|s| s.id == e.id)).collect();
        [shown, aside].concat()
    }

    /// The entry that GRUB takes by itself.
    pub fn default(&self) -> String {
        let said = self.h.ask(&["grub2-editenv", "-", "list"]).lines();
        said.iter().find_map(|line| line.strip_prefix("saved_entry=")).unwrap_or_default().trim().to_string()
    }

    /// The kernel to start this system with: the one it had last, or else the one that runs now, because that one works on this PC, or else the newest.
    pub fn best(&self, system: &Path, last: &str) -> Option<Entry> {
        let running = system::kernel(&self.h.pc);
        let mut fit: Vec<Entry> = self.all().into_iter().filter(|e| e.fits(self.h, system)).collect();
        let at = fit.iter().position(|e| e.id == last).or_else(|| fit.iter().position(|e| e.version == running)).unwrap_or(0);
        (!fit.is_empty()).then(|| fit.swap_remove(at))
    }

    /// The versions that this system can't use, but the other one can.
    pub fn only_for(&self, other: &Path, system: &Path) -> Vec<String> {
        self.all().into_iter().filter(|e| !e.fits(self.h, system) && e.fits(self.h, other)).map(|e| e.version).collect()
    }

    /// Sets the menu up for a system with the usual name, and for the one that is kept next to it.
    pub fn arrange(&self, system: &Path, last: &str, part: &str, kept: Option<&Kept>) -> io::Result<()> {
        let best = self.best(system, last).ok_or(io::ErrorKind::NotFound)?;
        self.set_up(system, &best, part, kept)
    }

    /// The same when another system gets the usual name. until: the one that has it now. The power can go at any moment, so the kernel that starts by
    /// itself fits both of them until the names are changed, if there is such a kernel.
    pub fn switch(
        &self,
        (system, last): (&Path, &str),
        part: &str,
        kept: Option<&Kept>,
        until: &Path,
        exchange: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let best = self.best(system, last).ok_or(io::ErrorKind::NotFound)?;
        let both = |e: &Entry| e.fits(self.h, system) && e.fits(self.h, until);
        let first = if both(&best) { None } else { self.all().into_iter().find(both) };
        self.set_up(system, first.as_ref().unwrap_or(&best), part, kept)?;
        exchange()?;
        if first.is_some() {
            let _ = self.start_with(&best); // the other one works, too
        }
        Ok(())
    }

    /// Is there something in it that only another system can use, or is something put aside that this one can? The power went then before two systems
    /// changed their places. other: that one, if it is known.
    pub fn is_for_another(&self, system: &Path, other: Option<&Path>) -> bool {
        let its = |e: &Entry| !e.fits(self.h, system) && other.is_none_or(|other| e.fits(self.h, other));
        self.entries(ASIDE).iter().any(|e| e.fits(self.h, system)) || self.entries(END).iter().any(its)
    }

    /// Puts the menu back in order when the power went before the names were changed: there is only one system then, the one that was there before.
    pub fn tidy(&self, system: &Path, part: &str) {
        let way = self.folder.read(&format!("{WAY_BACK}{END}")).ok();
        if way.is_none() && self.entries(ASIDE).is_empty() {
            return;
        }
        // the way back begins with the kernel that this system had before
        let image = way.as_deref().and_then(|text| field(text, "linux")).unwrap_or_default();
        let last = self.all().into_iter().find(|e| Path::new("/").join(&e.image) == Path::new(image)).map_or_else(|| self.default(), |e| e.id);
        let _ = self.arrange(system, &last, part, None);
    }

    fn set(&self, value: String) -> io::Result<()> {
        if self.h.ask(&["grub2-editenv", "-", "set", &value]).worked() { Ok(()) } else { Err(io::ErrorKind::Other.into()) }
    }

    fn start_with(&self, entry: &Entry) -> io::Result<()> {
        if self.default() == entry.id { Ok(()) } else { self.set(format!("saved_entry={}", entry.id)) }
    }

    /// first: what starts by itself. Every step on the way leaves a menu that works.
    fn set_up(&self, system: &Path, first: &Entry, part: &str, kept: Option<&Kept>) -> io::Result<()> {
        let back = |e: &Entry| self.folder.rename(&format!("{}{ASIDE}", e.id), &format!("{}{END}", e.id));
        let shown = self.entries(END);
        for entry in self.entries(ASIDE) {
            if shown.iter().any(|s| s.id == entry.id) {
                self.folder.remove(&format!("{}{ASIDE}", entry.id))?; // the kernel was installed once more since then
            } else if kept.is_none() || entry.fits(self.h, system) {
                back(&entry)?;
            }
        }
        match kept {
            Some(kept) => {
                let entry = self.best(kept.folder, kept.entry).ok_or(io::ErrorKind::NotFound)?;
                self.folder.put(&format!("{WAY_BACK}{END}"), 0o644, way_back(&entry, part, kept))?;
            }
            None if self.folder.has(&format!("{WAY_BACK}{END}")) => self.folder.remove(&format!("{WAY_BACK}{END}"))?,
            None => {}
        }
        self.start_with(first)?; // before the entries go that could have been the default
        if let Some(kept) = kept {
            for entry in self.entries(END).iter().filter(|e| !e.fits(self.h, system) && e.fits(self.h, kept.folder)) {
                self.folder.rename(&format!("{}{END}", entry.id), &format!("{}{ASIDE}", entry.id))?;
            }
            self.set("menu_show_once_timeout=10".into())?; // the way back should be seen once
        }
        Ok(())
    }

    /// The files of kernels that only the system had that is gone now. Their names come from the version alone, so nothing else is ever hit.
    pub fn orphans(&self) -> Vec<(String, Vec<PathBuf>)> {
        let modules = modules_folder(&self.h.pc);
        let used = |version: &str| modules.as_ref().is_none_or(|folder| folder.join(version).exists()) || version == system::kernel(&self.h.pc);
        let shown = self.entries(END);
        let gone = |e: Entry| {
            let v = &e.version;
            let taken = used(v) || shown.iter().any(|s| s.id == e.id || s.image == e.image || s.start_disk == e.start_disk);
            let names = [format!("vmlinuz-{v}"), format!("initramfs-{v}.img"), format!("System.map-{v}"), format!("config-{v}")];
            let more = [format!("symvers-{v}.xz"), format!("symvers-{v}.gz"), format!(".vmlinuz-{v}.hmac")];
            let files = names.into_iter().chain(more).map(|name| Path::new("/boot").join(name));
            let files = files.filter(|f| self.h.pc.path(f).symlink_metadata().is_ok_and(|m| !m.is_dir())).collect();
            (!taken).then_some((e.version, files))
        };
        self.entries(ASIDE).into_iter().filter_map(gone).collect()
    }

    /// Takes the entry of a kernel away that was put aside.
    pub fn forget(&self, version: &str) {
        for entry in self.entries(ASIDE).iter().filter(|e| e.version == version) {
            let _ = self.folder.remove(&format!("{}{ASIDE}", entry.id));
        }
    }
}

/// The same entry for the part under its other name.
fn way_back(entry: &Entry, part: &str, kept: &Kept) -> String {
    let flags = |word: &str| match word.strip_prefix("rootflags=") {
        Some(options) => {
            let one = |o: &str| {
                let ours = o.strip_prefix("subvol=").is_some_and(|name| name.strip_prefix('/').unwrap_or(name) == part);
                if ours { format!("subvol={}", kept.name) } else { o.to_string() }
            };
            format!("rootflags={}", options.split(',').map(one).collect::<Vec<_>>().join(","))
        }
        None => word.to_string(),
    };
    let options = entry.options.split_whitespace().map(flags).collect::<Vec<_>>().join(" ");
    let line = |line: &str| match line.split_whitespace().next().unwrap_or_default() {
        "title" => format!("title {}\n", kept.title),
        "version" => "version 0-tux-crew\n".into(),
        "options" => format!("options {options}\n"),
        _ => format!("{line}\n"),
    };
    entry.text.lines().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const OLD: &str = "7.2.11-300.fc45.x86_64";
    const NEW: &str = "7.3.11-300.fc45.x86_64";
    const KEPT: &str = "root.before-20261226-013000";

    fn entry(version: &str) -> String {
        format!(
            "title Fedora Linux ({version}) 45\nversion {version}\nlinux /vmlinuz-{version}\ninitrd /initramfs-{version}.img\n\
             options root=UUID=1 ro rootflags=subvol=root,compress=zstd:1 rhgb quiet\ngrub_users $grub_users\ngrub_class fedora\n"
        )
    }

    /// Two kernels in /boot. The system "/then" has the modules of the old one, and this one those of both.
    fn bench() -> Bench {
        let b = Bench::new();
        for version in [OLD, NEW] {
            b.pc.put(&format!("{FOLDER}/abc-{version}.conf"), entry(version));
            b.pc.put(&format!("/boot/vmlinuz-{version}"), "");
            b.pc.put(&format!("/boot/initramfs-{version}.img"), "");
            b.pc.put(&format!("/usr/lib/modules/{version}/modules.dep"), "");
        }
        b.pc.put(
            &format!("{FOLDER}/abc-0-rescue.conf"),
            "title Rescue\nversion 0-rescue-abc\nlinux /vmlinuz-0\ninitrd /initramfs-0.img\noptions root=UUID=1\n",
        );
        b.pc.put(&format!("/then/usr/lib/modules/{OLD}/modules.dep"), "");
        b.pc.put("/boot/grub2/grub.cfg", "set default=\"${saved_entry}\"\nblscfg\n");
        b.pc.put("/proc/sys/kernel/osrelease", NEW);
        let env = b.pc.path("/boot/grub2/env").display().to_string();
        b.pc.put("/boot/grub2/env", format!("saved_entry=abc-{NEW}\n"));
        b.program(
            "grub2-editenv",
            &format!(
                "[ \"$2\" = list ] && {{ while read -r l; do echo \"$l\"; done <'{env}'; exit; }}\n\
                 case $3 in saved_entry=*) echo \"$3\" >'{env}' ;; *) echo \"$3\" >>'{env}' ;; esac"
            ),
        );
        b
    }

    fn files(b: &Bench) -> Vec<String> {
        let names = b.pc.list(FOLDER).into_iter().filter_map(|p| Some(p.file_name()?.to_str()?.to_string()));
        let mut names: Vec<String> = names.filter(|n| !n.contains("rescue")).collect();
        names.sort_unstable();
        names
    }

    /// TuneD's script for kernel-install puts its own words behind the start disk and the options.
    #[test]
    fn entries_with_words_of_grub_count_too() {
        let b = bench();
        let more = entry(NEW).replace(".img\n", ".img $tuned_initrd\n").replace(" quiet\n", " quiet $tuned_params\n");
        b.pc.put(&format!("{FOLDER}/abc-{NEW}.conf"), &more);
        let h = b.helper();
        let (now, then) = (b.pc.path("/"), b.pc.path("/then"));
        let menu = Menu::open(&h, "root").map_err(|e| panic!("{e}")).unwrap();
        assert_eq!((menu.best(&now, "").unwrap().version, menu.only_for(&now, &then)), (NEW.into(), vec![NEW.to_string()]));
        let last = menu.default();
        menu.arrange(&then, &last, "root", Some(&Kept { folder: &now, name: KEPT, title: "The other one", entry: &last })).unwrap();
        assert_eq!(files(&b), [format!("{WAY_BACK}.conf"), format!("abc-{OLD}.conf"), format!("abc-{NEW}.conf.before")]);
        let way = b.pc.read(format!("{FOLDER}/{WAY_BACK}.conf")).unwrap();
        assert!(way.contains(&format!("initrd /initramfs-{NEW}.img $tuned_initrd\n")) && way.contains("quiet $tuned_params\n"), "{way}");
        menu.arrange(&now, &last, "root", None).unwrap();
        assert_eq!(b.pc.read(format!("{FOLDER}/abc-{NEW}.conf")).unwrap(), more);
    }

    #[test]
    fn the_menu_fits_both_systems_and_comes_back() {
        let b = bench();
        let h = b.helper();
        let (now, then) = (b.pc.path("/"), b.pc.path("/then"));
        let menu = Menu::open(&h, "root").map_err(|e| panic!("{e}")).unwrap();
        let last = menu.default();
        assert_eq!(menu.best(&then, &last).unwrap().version, OLD);
        assert_eq!((menu.best(&now, "").unwrap().version, menu.only_for(&now, &then)), (NEW.into(), vec![NEW.to_string()]));
        let kept = Kept { folder: &now, name: KEPT, title: "The other one", entry: &last };
        menu.arrange(&then, &last, "root", Some(&kept)).unwrap();
        assert_eq!(files(&b), [format!("{WAY_BACK}.conf"), format!("abc-{OLD}.conf"), format!("abc-{NEW}.conf.before")]);
        assert_eq!(menu.default(), format!("abc-{OLD}"));
        assert!(b.pc.read("/boot/grub2/env").unwrap().contains("menu_show_once_timeout=10"));
        let way = b.pc.read(format!("{FOLDER}/{WAY_BACK}.conf")).unwrap();
        for line in [
            "title The other one",
            &format!("linux /vmlinuz-{NEW}"),
            &format!("options root=UUID=1 ro rootflags=subvol={KEPT},compress=zstd:1 rhgb quiet"),
            "grub_users $grub_users",
        ] {
            assert!(way.lines().any(|l| l == line), "{line}\n{way}");
        }
        assert_eq!(way.matches("version ").count(), 1);
        // the usual system can use both, so everything is as it was
        menu.arrange(&now, &last, "root", None).unwrap();
        assert_eq!(files(&b), [format!("abc-{OLD}.conf"), format!("abc-{NEW}.conf")]);
        assert_eq!(menu.default(), last);
        assert_eq!(b.pc.read(format!("{FOLDER}/abc-{NEW}.conf")).unwrap(), entry(NEW));
    }

    #[test]
    fn the_power_goes_in_the_middle_of_it() {
        let b = bench();
        let h = b.helper();
        let (now, then) = (b.pc.path("/"), b.pc.path("/then"));
        let menu = Menu::open(&h, "root").map_err(|e| panic!("{e}")).unwrap();
        let (new, old) = (format!("abc-{NEW}"), format!("abc-{OLD}"));
        // back to this system from the other one, which can't use the new kernel: until the names are changed, neither gets one it can't use
        menu.start_with(&menu.best(&then, "").unwrap()).unwrap();
        let kept = Kept { folder: &then, name: KEPT, title: "The other one", entry: &old };
        let cut = || {
            assert_eq!(menu.default(), old);
            Ok(())
        };
        menu.switch((&now, &new), "root", Some(&kept), &then, cut).unwrap();
        assert_eq!(menu.default(), new);
        // going back ended before the names were changed: this system is the only one, and its menu is made for another
        let kept = Kept { folder: &now, name: KEPT, title: "The other one", entry: &new };
        assert!(menu.switch((&then, &new), "root", Some(&kept), &now, || Err(io::ErrorKind::Other.into())).is_err());
        assert_eq!((files(&b).len(), menu.default()), (3, old.clone()));
        menu.tidy(&now, "root");
        assert_eq!((files(&b), menu.default()), (vec![format!("{old}.conf"), format!("{new}.conf")], new));
    }

    #[test]
    fn a_kernel_that_was_installed_again_wins() {
        let b = bench();
        b.pc.put(&format!("{FOLDER}/abc-{NEW}.conf.before"), entry(NEW).replace("quiet", "old"));
        let h = b.helper();
        let menu = Menu::open(&h, "root").map_err(|e| panic!("{e}")).unwrap();
        menu.arrange(&b.pc.path("/"), "", "root", None).unwrap();
        assert_eq!(files(&b), [format!("abc-{OLD}.conf"), format!("abc-{NEW}.conf")]);
        assert!(b.pc.read(format!("{FOLDER}/abc-{NEW}.conf")).unwrap().contains("quiet"));
    }

    #[test]
    fn only_kernels_that_nobody_has_any_more_are_orphans() {
        let b = bench();
        std::fs::rename(b.pc.path(format!("{FOLDER}/abc-{NEW}.conf")), b.pc.path(format!("{FOLDER}/abc-{NEW}.conf.before"))).unwrap();
        b.pc.put("/boot/vmlinuz-7.3.11-300.fc45.x86_64.mine", "");
        let h = b.helper();
        let menu = Menu::open(&h, "root").map_err(|e| panic!("{e}")).unwrap();
        assert!(menu.orphans().is_empty()); // this system still has the modules
        std::fs::remove_dir_all(b.pc.path(format!("/usr/lib/modules/{NEW}"))).unwrap();
        assert!(menu.orphans().is_empty()); // and now it still runs with it
        b.pc.put("/proc/sys/kernel/osrelease", OLD);
        let files = [format!("/boot/vmlinuz-{NEW}"), format!("/boot/initramfs-{NEW}.img")].map(PathBuf::from).to_vec();
        assert_eq!(menu.orphans(), [(NEW.to_string(), files)]);
        menu.forget(NEW);
        assert!(menu.orphans().is_empty());
    }

    #[test]
    fn menus_that_this_app_leaves_alone() {
        let b = bench();
        let why = |b: &Bench, part: &str| Menu::open(&b.helper(), part).err().unwrap_or_default();
        assert!(why(&b, "other").contains("doesn't name the part"));
        b.pc.put("/boot/grub2/grub.cfg", "blscfg\n"); // the first entry is always the default
        assert!(why(&b, "root").contains("the way Fedora does it"));
        let b = bench();
        b.pc.put(
            &format!("{FOLDER}/abc-{OLD}.conf"),
            entry(OLD).replace("options root=UUID=1 ro rootflags=subvol=root,compress=zstd:1", "options $kernelopts"),
        );
        assert!(why(&b, "root").contains("doesn't name the part"));
    }

    #[test]
    fn no_kernel_fits() {
        let b = bench();
        std::fs::remove_file(b.pc.path(format!("/boot/initramfs-{OLD}.img"))).unwrap();
        let h = b.helper();
        let menu = Menu::open(&h, "root").map_err(|e| panic!("{e}")).unwrap();
        assert!(menu.best(&b.pc.path("/then"), "").is_none());
        let before = files(&b);
        assert!(menu.arrange(&b.pc.path("/then"), "", "root", None).is_err());
        assert_eq!(files(&b), before);
    }
}
