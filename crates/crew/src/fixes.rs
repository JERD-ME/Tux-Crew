// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app can repair, update and tidy up on this system.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::packages::file_owner;
use crate::pc::{Emit, Pc, Stopper};
use crate::report::{Facts, Report};
use crate::step::{Digest, Fix, command, ended, job, worked};
use crate::system::{Pm, System, has_systemd};
use crate::text::human;
use crate::{drivers, keep, leftovers, power, repairs, topgrade, tr, trash};

// ---------- the files of the packages -----------------------------------------

/// Why a file never matches its package, for the few where that is understood. Kept short on purpose: only add a case that is understood.
fn harmless(path: &str) -> Option<String> {
    static FONTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^/usr/share/fonts/msttcore/.*\.(ttf|ttc)$").expect("a fixed pattern"));
    static TEX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^/usr/share/(texlive/texmf-dist|texmf)/tex/generic/config/language\.(dat|def|dat\.lua)$").expect("a fixed pattern")
    });
    if FONTS.is_match(path) {
        Some(tr!("Microsoft fonts. Their package downloads the fonts after it is installed, so they never match"))
    } else if TEX.is_match(path) {
        Some(tr!("TeX language lists. TeX Live rewrites them whenever a language is added"))
    } else {
        None
    }
}

fn is_help(path: &str) -> bool {
    let kind = path.strip_prefix("/usr/share/").and_then(|rest| rest.split_once('/')).map(|(kind, _)| kind);
    matches!(kind, Some("doc" | "man" | "info" | "locale" | "help"))
}

fn section(lines: &mut Vec<String>, title: String, rows: &[String], limit: usize) {
    lines.push(title);
    lines.extend(rows.iter().take(limit).map(|row| format!("  {row}")));
    if rows.len() > limit {
        lines.push(tr!("  and {n} more", n = rows.len() - limit));
    }
    lines.push(String::new());
}

/// Sorts the files that differ from their packages, so a changed program stands out from known noise.
/// compared: were the contents looked at, or only whether each file is there?
pub fn file_report(pc: &Pc, raw: &[String], compared: bool) -> (Vec<String>, i32) {
    const MOST: usize = 100;
    let (mut programs, mut settings, mut left_out) = (vec![], vec![], vec![]);
    let mut expected: Vec<(String, Vec<String>)> = vec![];
    for line in raw {
        let mut words = line.char_indices().filter(|(_, c)| c.is_whitespace()).map(|(at, c)| &line[at + c.len_utf8()..]);
        let Some(path) = words.find(|rest| rest.starts_with('/')) else { continue };
        if path.starts_with("/run/") || path.starts_with("/var/run/") {
            continue; // emptied at every start, so "missing" means nothing
        }
        let missing = line.starts_with("missing");
        let unread = compared && line.as_bytes().get(2) == Some(&b'?') && !line.contains("??");
        let shown = format!(
            "{path} ({})",
            match () {
                () if missing => tr!("missing"),
                () if unread => tr!("can't be read, so the disk may be damaged"),
                () => tr!("changed"),
            }
        );
        if let Some(reason) = harmless(path).filter(|_| !missing && !unread) {
            match expected.iter_mut().find(|(known, _)| *known == reason) {
                Some((_, paths)) => paths.push(path.into()),
                None => expected.push((reason, vec![path.into()])),
            }
        } else if path.starts_with("/etc/") && !unread {
            settings.push(shown);
        } else if missing && is_help(path) {
            left_out.push(shown);
        } else {
            let owner = if programs.len() < MOST { file_owner(pc, path) } else { None };
            programs.push(shown + &owner.map(|owner| tr!("  from package {owner}", owner)).unwrap_or_default());
        }
    }

    let mut lines = vec![];
    if !programs.is_empty() {
        let title = tr!(
            "LOOK AT THESE: {n} program or data file(s) differ from their package. If you didn't change them yourself, reinstall the package:",
            n = programs.len()
        );
        section(&mut lines, title, &programs, MOST);
    } else if compared {
        lines.extend([tr!("No changed or missing programs or libraries."), String::new()]);
    } else {
        lines.extend([tr!("No missing programs or libraries. On this system, the app can't tell whether a file was changed."), String::new()]);
    }
    if !settings.is_empty() {
        let title = tr!(
            "Settings files ({n}). Usually removed or changed by you or an installer. No action needed unless something stopped working:",
            n = settings.len()
        );
        section(&mut lines, title, &settings, MOST);
    }
    if !left_out.is_empty() {
        let title = tr!("Missing help pages and translations ({n}). They don't affect how programs run:", n = left_out.len());
        section(&mut lines, title, &left_out, 20);
    }
    for (reason, paths) in &expected {
        section(&mut lines, tr!("Expected ({n}). {reason}:", n = paths.len(), reason), paths, MOST);
    }
    lines.pop();
    (lines, if programs.is_empty() { ended::DONE } else { ended::FOUND })
}

// ---------- steps without root ------------------------------------------------

/// Lists the runtimes that no Flatpak app needs.
pub fn flatpak_unused(pc: &Pc, emit: &mut dyn Emit) -> i32 {
    static ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[0-9]+\.\s").expect("a fixed pattern"));
    static GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s{2,}|\t").expect("a fixed pattern"));
    static AROUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]+\.\s*(\[.\])?\s*|\s+r$").expect("a fixed pattern"));
    let mut out: Vec<String> = vec![];
    // answering "n" makes flatpak list the runtimes and stop
    pc.stream_with(&["flatpak", "uninstall", "--unused"], &mut out, Some("n\nn\n"), &Stopper::default());
    if out.iter().any(|line| line.contains("Nothing unused")) {
        return ended::DONE;
    }
    let rows: Vec<&String> = out.iter().filter(|line| ROW.is_match(line)).collect();
    for row in &rows {
        emit.line(&AROUND.replace_all(&GAP.replace_all(row.trim(), "  "), ""));
    }
    if rows.is_empty() {
        out.iter().for_each(|line| emit.line(line));
        return ended::FAILED;
    }
    ended::DONE
}

/// Removes them, unless that would touch what is on the never-touch list.
pub fn flatpak_cleanup(pc: &Pc, emit: &mut dyn Emit) -> i32 {
    let never = match keep::guard(pc) {
        Ok(never) => never,
        Err(e) => {
            emit.line(&e.to_string());
            return ended::KEPT;
        }
    };
    if !never.is_empty() {
        let mut folders = BTreeSet::from([pc.path("/var/lib/flatpak"), pc.home.join(".local/share/flatpak")]);
        match leftovers::installations(pc) {
            Ok(found) => folders.extend(found.into_iter().map(|(_, folder)| folder)),
            Err(e) => {
                emit.line(&tr!("Nothing was removed: {e}.", e = e.0));
                return ended::KEPT;
            }
        }
        if let Some(folder) = folders.iter().find(|folder| never.near(folder)) {
            emit.line(&tr!("Nothing was removed: {folder} is on your never-touch list, or a part of it is.", folder = pc.shown(folder)));
            return ended::KEPT;
        }
    }
    worked(pc.stream(&["flatpak", "uninstall", "--unused", "-y", "--noninteractive"], emit))
}

pub fn firmware_updates(pc: &Pc) -> bool {
    pc.have("fwupdmgr") && pc.run(["fwupdmgr", "get-updates", "--no-metadata-check"]).0 == 0
}

// ---------- which fixes there are ---------------------------------------------

/// The fixes that apply to this system, in the order in which they run, and the ones to tick.
pub fn available_fixes(pc: &Pc, system: &System, results: &[Report]) -> (Vec<Fix>, BTreeSet<String>) {
    let mut facts = Facts::default();
    results.iter().for_each(|r| facts.add(&r.facts));
    let suggested: BTreeSet<&str> = results.iter().flat_map(|r| &r.suggest).map(String::as_str).collect();
    let (pm, known) = (system.pm, system.pm != Pm::None);
    let listed = |fix: Fix| Fix { has_preview: true, ..fix };
    let slow = |fix: Fix| Fix { group: "slow".into(), ..fix };
    let mut fixes = vec![];

    // Removals go first: they free up /boot before a new kernel arrives, and the lists the user approved can't be changed by the updates.
    if matches!(pm, Pm::Dnf | Pm::Apt | Pm::Pacman) {
        let kernels = if pm == Pm::Apt { tr!(". Old kernels are included") } else { String::new() };
        let note = tr!("You see the exact list before anything is removed") + &kernels;
        fixes.push(listed(Fix::admin("unneeded", tr!("Remove packages nothing needs anymore"), note)));
    }
    if pm == Pm::Dnf {
        let note = if facts.boot_full { tr!("/boot is getting full") } else { tr!("You see which ones first") };
        fixes.push(listed(Fix::admin("kernels", tr!("Remove old kernels, keeping two"), note)));
    }
    let flatpak = pc.have("flatpak");
    if flatpak {
        let fix = Fix::own("flatpak-unused", tr!("Remove unused Flatpak runtimes"), tr!("You see the exact list first"), job(flatpak_cleanup));
        fixes.push(listed(Fix { preview: Some(job(flatpak_unused)), ..fix }));
    }
    if known {
        fixes.push(Fix::admin("upgrade", tr!("Install system updates"), tr!("Can take a while. Don't turn the PC off while it runs")));
    }
    if flatpak {
        fixes.push(Fix::own("flatpak-update", tr!("Update Flatpak apps"), "", command(&["flatpak", "update", "-y", "--noninteractive"])));
    }
    if facts.firmware {
        let note = tr!("BIOS, SSD or device updates. Some finish at the next restart");
        let confirm = tr!("Firmware updates: save your work and, on a laptop, plug in the charger. Never cut the power while one installs.");
        fixes.push(listed(Fix { confirm, ..Fix::admin("firmware", tr!("Install firmware updates"), note) }));
    }
    fixes.extend(topgrade::step(pc));
    if suggested.contains("nvidia") {
        fixes.extend(nvidia_fix(pc, system));
    }
    let takes = |size: u64| if size > 0 { tr!("They take up {size} now. ", size = human(size)) } else { String::new() };
    if known {
        let size = takes(facts.downloads);
        // there, the versions from before an update are often nowhere else
        let note = if pc.have("apt-get") || pc.have("pacman") && !pc.have("paccache") {
            tr!("{size}Packages are downloaded again if they're needed. Updates whose earlier versions are only here can't be undone any more", size)
        } else {
            tr!("{size}Packages are downloaded again if they're needed", size)
        };
        fixes.push(Fix::admin("clean", tr!("Clear the package download cache"), note));
    }
    if pc.have("journalctl") {
        let note = tr!("{size}They go in whole files, so some newer messages can go with them. This can't be undone", size = takes(facts.logs));
        fixes.push(Fix::admin("logs", tr!("Delete system logs older than 4 weeks"), note));
    }
    if suggested.contains("trim") {
        let note = tr!("Once a week, in the background. It uses the timer that your system brings along");
        fixes.push(Fix::admin("trim", tr!("Turn on regular SSD trim"), note));
    }
    if suggested.contains("trim-now") {
        fixes.push(Fix::admin("trim-now", tr!("Trim the SSD once"), tr!("Takes up to a few minutes. Your files stay as they are")));
    }
    if facts.trash > 0 {
        fixes.push(trash::fix(facts.trash));
    }
    if suggested.contains("session-failed") {
        fixes.push(session_failed());
    }
    fixes.extend(facts.power.as_ref().and_then(power::step));

    if known {
        let compared = pm != Pm::Pacman;
        let (note, fine) = if compared {
            (tr!("Several minutes. Finds damaged or missing files"), String::new())
        } else {
            (tr!("Finds missing files. Changed ones can't be found on this system"), tr!("Done, no program files missing"))
        };
        let digest: Digest = Arc::new(move |pc, raw| file_report(pc, raw, compared));
        fixes.push(slow(Fix { digest: Some(digest), fine, ..Fix::admin("verify", tr!("Check every installed program file"), note) }));
    }
    if system.root_fs == "btrfs" {
        let note = tr!("A btrfs scrub: 30 minutes or more. You can keep using the PC");
        fixes.push(slow(Fix::admin("scrub", tr!("Check the whole disk for corrupted data"), note)));
    }
    let ticked = fixes.iter().map(|f| f.id.clone()).filter(|id| suggested.contains(id.as_str())).collect();
    (fixes, ticked)
}

pub fn session_failed() -> Fix {
    let act = job(|pc, emit| {
        let code = worked(pc.stream(&["systemctl", "--user", "reset-failed"], emit));
        if code == ended::DONE {
            emit.line(&tr!("Cleared."));
        }
        code
    });
    let note = tr!("Apps and startup items of your own account. Changes nothing else");
    Fix::own("session-failed", tr!("Clear old \"failed\" marks in your session"), note, act)
}

/// Not on a system that is one image, nor with the programs that keep the boot image where the usual tools don't write.
/// The admin helper says the same.
pub fn can_rebuild(pc: &Pc, system: &System) -> bool {
    system.pm != Pm::None && !pc.have("sdbootutil") && !pc.have("limine-mkinitcpio")
}

/// None where it can't work, and where there is nothing to build.
pub fn nvidia_fix(pc: &Pc, system: &System) -> Option<Fix> {
    if !drivers::fix_fits(pc, system) {
        return None;
    }
    let note = tr!("When the driver broke after an update. Takes several minutes, then restart");
    let confirm = tr!("Don't turn the PC off while the driver and boot image are rebuilt.");
    Some(Fix { confirm, ..Fix::admin("nvidia", tr!("Rebuild the NVIDIA driver"), note) })
}

/// What systemd says about each of these services, such as "active". Nothing when it doesn't answer for all of them.
pub fn unit_states<'a>(pc: &Pc, units: &[&'a str], user: bool) -> Vec<(&'a str, String)> {
    let names = units.iter().map(|unit| format!("{unit}.service"));
    let start = ["systemctl", "--user", "is-active"].into_iter().filter(|word| user || *word != "--user").map(String::from);
    let out = pc.run_for(10.0, start.chain(names)).1;
    let states: Vec<String> = out.lines().map(String::from).collect();
    if states.len() == units.len() { units.iter().copied().zip(states).collect() } else { vec![] }
}

/// The page "Fix something": what helps when a part of the system doesn't work.
pub fn recovery_fixes(pc: &Pc, system: &System) -> Vec<Fix> {
    let restart = |units: &[&str]| {
        let units = units.iter().map(|unit| format!("{unit}.service"));
        command(&["systemctl", "--user", "restart"].into_iter().map(String::from).chain(units).collect::<Vec<_>>())
    };
    let in_use = |state: &str| matches!(state, "active" | "activating" | "reloading" | "failed");
    let systemd = has_systemd(pc);
    let mut fixes = vec![];
    if systemd && system.is_kde() {
        // Plasma can also start without systemd, and then these would start a second one
        let states = unit_states(pc, &["plasma-plasmashell", "plasma-kwin_wayland"], true);
        let runs = |unit: &str| states.iter().any(|(name, state)| *name == unit && in_use(state));
        if runs("plasma-plasmashell") {
            let note = tr!("When the panel or desktop is frozen or glitchy. Your apps stay open");
            fixes.push(Fix::own("plasma", tr!("Restart the desktop panel"), note, restart(&["plasma-plasmashell"])));
        }
        if runs("plasma-kwin_wayland") && pc.env("XDG_SESSION_TYPE").is_some_and(|kind| kind == "wayland") {
            let note = tr!("When windows or graphics are glitchy");
            let confirm = tr!("Save your work first. Some apps may close, and so may this one.");
            fixes.push(Fix { confirm, ..Fix::own("kwin", tr!("Restart the window manager"), note, restart(&["plasma-kwin_wayland"])) });
        }
    }
    if systemd {
        // PipeWire can be there only for the screen, while PulseAudio plays the sound
        const SOUND: [&str; 4] = ["pipewire", "pipewire-pulse", "pulseaudio", "wireplumber"];
        let mut units: Vec<&str> = unit_states(pc, &SOUND, true).into_iter().filter(|(_, state)| in_use(state)).map(|(unit, _)| unit).collect();
        if units.is_empty() {
            let there = |unit: &&str| pc.run_for(10.0, ["systemctl", "--user", "cat", &format!("{unit}.service")]).0 == 0;
            units = SOUND.into_iter().filter(there).collect();
        }
        if !units.is_empty() {
            fixes.push(Fix::own("audio", tr!("Restart sound"), tr!("When there is no sound"), restart(&units)));
        }
        if unit_states(pc, &["NetworkManager"], false).iter().any(|(_, state)| in_use(state)) {
            let note = tr!("When you can't get online. The connection drops for a few seconds");
            fixes.push(Fix::admin("network", tr!("Restart the network"), note));
        }
    }
    fixes.extend(nvidia_fix(pc, system));
    if can_rebuild(pc, system) && ["dracut", "update-initramfs", "mkinitcpio"].iter().any(|tool| pc.have(tool)) {
        let note = tr!("Rarely needed. Try this if the PC has trouble starting");
        let confirm = tr!("Don't turn the PC off while the boot image is rebuilt.");
        fixes.push(Fix { confirm, ..Fix::admin("boot-image", tr!("Rebuild the boot image"), note) });
    }
    fixes.extend(repairs::flatpak(pc));
    fixes.extend(repairs::store(pc));
    if systemd {
        fixes.push(session_failed());
        let note = tr!("After you've fixed the cause. Needs your password");
        fixes.push(Fix::admin("reset-failed", tr!("Clear \"failed\" marks from system services"), note));
    }
    fixes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::step::Mark;
    use std::sync::Mutex;
    use tempfile::TempDir;

    type Asked = Arc<Mutex<Vec<String>>>;

    /// A made-up PC that notes which commands ran.
    fn pretend(answer: impl Fn(&str) -> Option<(i32, &'static str)> + Send + Sync + 'static) -> (Pc, Asked, TempDir) {
        let (folder, asked) = (tempfile::tempdir().unwrap(), Asked::default());
        let hears = asked.clone();
        let pc = Pc::pretend(folder.path()).answers(move |cmd| {
            let cmd = cmd.join(" ");
            let found = answer(&cmd);
            hears.lock().unwrap().push(cmd);
            found.map(|(code, out)| (code, out.to_string()))
        });
        (pc, asked, folder)
    }

    fn system(pm: Pm) -> System {
        System { pm, root_fs: "ext4".into(), ..System::default() }
    }

    fn act(pc: &Pc, fix: &Fix) -> (i32, Vec<String>) {
        let mut out = vec![];
        let end = fix.job.as_ref().unwrap()(pc, &mut out);
        (end.code, out)
    }

    fn report(raw: &[&str]) -> (Vec<String>, i32) {
        file_report(&pretend(|_| None).0, &raw.iter().map(|line| line.to_string()).collect::<Vec<_>>(), true)
    }

    // ---- the files of the packages ----

    const NOISE: [&str; 6] = [
        "S.5....T.    /usr/share/fonts/msttcore/times.ttf",
        "SM5....T.    /usr/share/fonts/msttcore/verdana.ttf",
        "missing     /etc/yum.repos.d/example-local.repo",
        "S.5....T.    /usr/share/texlive/texmf-dist/tex/generic/config/language.dat",
        "S.5....T.    /usr/share/texlive/texmf-dist/tex/generic/config/language.def",
        "missing     /run/motd.d",
    ];

    fn verify(pc: &Pc, pm: Pm) -> Fix {
        available_fixes(pc, &system(pm), &[]).0.into_iter().find(|f| f.id == "verify").unwrap()
    }

    #[test]
    fn known_noise_is_sorted_and_never_hidden() {
        let (lines, code) = report(&NOISE);
        let fix = verify(&pretend(|_| None).0, Pm::Dnf);
        assert_eq!(fix.outcome(&code.into()), (Mark::Ok, "Done, no program files changed".into()));
        assert_eq!(lines[0], "No changed or missing programs or libraries.");
        let text = lines.join("\n");
        for path in ["times.ttf", "verdana.ttf", "example-local", "language.dat", "language.def"] {
            assert!(text.contains(path), "{path}");
        }
        assert!(!text.contains("motd") && text.contains("Expected (2). TeX language lists."), "{text}");
    }

    #[test]
    fn a_real_change_stands_out() {
        // a missing font is not waved through
        let (lines, code) = report(&[&NOISE[..], &["S.5....T.    /usr/bin/ls", "missing     /usr/share/fonts/msttcore/times.ttf"]].concat());
        assert_eq!(verify(&pretend(|_| None).0, Pm::Dnf).outcome(&code.into()).0, Mark::Warn);
        assert!(lines[0].starts_with("LOOK AT THESE: 2"));
        assert_eq!(lines[1], "  /usr/bin/ls (changed)");
        let (lines, code) = report(&["..?......    /usr/lib64/libssl.so.3", "??5??????    /usr/bin/ls"]);
        assert_eq!((code, &lines[1][..]), (ended::FOUND, "  /usr/lib64/libssl.so.3 (can't be read, so the disk may be damaged)"));
        assert_eq!(lines[2], "  /usr/bin/ls (changed)"); // so says dpkg
    }

    #[test]
    fn what_is_missing_and_which_package_it_is_from() {
        let raw = ["missing     /usr/lib/modules/6.12/vmlinuz", "missing     /usr/share/man/man1/man.1.gz", "missing   c /usr/bin/my tool", "odd"];
        let (pc, ..) = pretend(|cmd| match cmd {
            "rpm" => Some((0, "")),
            _ if cmd.ends_with("/vmlinuz") => Some((0, "kernel-core")),
            _ if cmd.starts_with("rpm") => Some((1, "not owned")),
            _ => None,
        });
        let (lines, code) = file_report(&pc, &raw.map(String::from), true);
        assert_eq!(code, ended::FOUND);
        assert_eq!(lines[1..3], ["  /usr/lib/modules/6.12/vmlinuz (missing)  from package kernel-core", "  /usr/bin/my tool (missing)"]);
        assert_eq!(lines.last().unwrap(), "  /usr/share/man/man1/man.1.gz (missing)");
    }

    #[test]
    fn long_lists_are_cut() {
        let raw: Vec<String> = (0..130).map(|n| format!("missing     /usr/share/doc/{n}")).collect();
        let (lines, code) = file_report(&pretend(|_| None).0, &raw, true);
        assert_eq!((code, lines.len(), &lines.last().unwrap()[..]), (0, 24, "  and 110 more"));
    }

    #[test]
    fn what_isnt_compared_is_said() {
        let (pc, ..) = pretend(|_| None);
        let first = |pm| verify(&pc, pm).digest.unwrap()(&pc, &[]).0[0].clone();
        assert!(first(Pm::Pacman).contains("can't tell whether a file was changed"));
        assert_eq!(first(Pm::Dnf), "No changed or missing programs or libraries.");
        assert_ne!(verify(&pc, Pm::Pacman).note, verify(&pc, Pm::Dnf).note);
        assert_eq!(verify(&pc, Pm::Pacman).outcome(&0.into()).1, "Done, no program files missing");
    }

    // ---- steps ----

    #[test]
    fn unused_runtimes() {
        let list = |out: &'static str| {
            let (pc, ..) = pretend(move |cmd| cmd.starts_with("flatpak").then_some((1, out)));
            let mut lines = vec![];
            (flatpak_unused(&pc, &mut lines), lines)
        };
        assert_eq!(list("Nothing unused to uninstall"), (0, vec![]));
        assert_eq!(
            list(
                "\n        ID            Branch      Op\n 1. [-] org.example.Platform    24.08\tr\n 2.\torg.example.Locale   24.08   r\n\nProceed? [Y/n]: n"
            ),
            (0, vec!["org.example.Platform  24.08".to_string(), "org.example.Locale  24.08".into()])
        );
        assert_eq!(list("error: it broke"), (1, vec!["error: it broke".to_string()]));
    }

    #[test]
    fn runtimes_on_the_never_touch_list_stay() {
        let (pc, asked, _folder) = pretend(|cmd| cmd.starts_with("flatpak").then_some((0, "")));
        let clean = |pc: &Pc| {
            let mut out = vec![];
            (flatpak_cleanup(pc, &mut out), out)
        };
        let ran = || asked.lock().unwrap().iter().filter(|cmd| cmd.starts_with("flatpak uninstall")).count();
        let keep_only = |path: std::path::PathBuf| keep::save(&pc, &[keep::folder(&path)]).unwrap();

        std::fs::create_dir_all(keep::file(&pc).parent().unwrap()).unwrap();
        std::fs::write(keep::file(&pc), "{").unwrap();
        assert_eq!(clean(&pc), (ended::KEPT, vec![keep::Unreadable.to_string()]));
        std::fs::remove_file(keep::file(&pc)).unwrap();
        keep_only(pc.home.join(".local/share/flatpak/app"));
        assert_eq!(clean(&pc).0, ended::KEPT);
        keep_only(pc.path("/var/lib/flatpak"));
        assert_eq!(clean(&pc), (ended::KEPT, vec!["Nothing was removed: /var/lib/flatpak is on your never-touch list, or a part of it is.".into()]));
        keep_only(pc.home.join("data/flatpak/runtime")); // where flatpak really works then
        assert_eq!(clean(&pc.clone().with_env("XDG_DATA_HOME", pc.home.join("data"))).0, ended::KEPT);
        assert_eq!(ran(), 0);
        keep_only(pc.home.join("x"));
        assert_eq!((clean(&pc).0, ran()), (0, 1));
    }

    #[test]
    fn old_marks_of_the_session() {
        let clear = |code| act(&pretend(move |_| Some((code, ""))).0, &session_failed());
        assert_eq!((clear(0), clear(1)), ((0, vec!["Cleared.".into()]), (1, vec![])));
    }

    // ---- which fixes there are ----

    /// states: what "systemctl is-active" says about each unit. The others are not installed.
    fn repairs_with(states: &'static [(&'static str, &'static str)]) -> (Vec<Fix>, Pc, Asked, TempDir) {
        let state = |unit: &str| states.iter().find(|(name, _)| Some(*name) == unit.strip_suffix(".service")).map(|(_, state)| *state);
        let (folder, asked) = (tempfile::tempdir().unwrap(), Asked::default());
        let hears = asked.clone();
        let pc = Pc::pretend(folder.path()).answers(move |cmd| {
            hears.lock().unwrap().push(cmd.join(" "));
            if cmd[0] != "systemctl" {
                return None;
            }
            match cmd.iter().position(|word| *word == "is-active") {
                Some(at) => Some((0, cmd[at + 1..].iter().map(|unit| state(unit).unwrap_or("inactive")).collect::<Vec<_>>().join("\n"))),
                None => Some((i32::from(cmd.contains(&"cat") && cmd.last().and_then(|unit| state(unit)).is_none()), String::new())),
            }
        });
        std::fs::create_dir_all(pc.path("/run/systemd/system")).unwrap();
        (recovery_fixes(&pc, &system(Pm::Dnf)), pc, asked, folder)
    }

    fn ids(fixes: &[Fix]) -> Vec<&str> {
        fixes.iter().map(|f| f.id.as_str()).collect()
    }

    /// Ubuntu 22.04 and Mint 21 have PipeWire for the screen, and PulseAudio for the sound.
    #[test]
    fn sound_on_pulseaudio() {
        for (states, units) in [
            (&[("pipewire", "active"), ("pulseaudio", "active"), ("wireplumber", "inactive")][..], "pipewire.service pulseaudio.service"),
            (
                &[("pipewire", "active"), ("pipewire-pulse", "failed"), ("wireplumber", "active")],
                "pipewire.service pipewire-pulse.service wireplumber.service",
            ),
            (&[("pulseaudio", "active")], "pulseaudio.service"),
            (&[("pulseaudio", "inactive")], "pulseaudio.service"), // nothing runs, so what is installed counts
        ] {
            let (fixes, pc, asked, _folder) = repairs_with(states);
            act(&pc, fixes.iter().find(|f| f.id == "audio").unwrap());
            assert_eq!(asked.lock().unwrap().last().unwrap(), &format!("systemctl --user restart {units}"));
        }
        assert_eq!(ids(&repairs_with(&[]).0), ["session-failed", "reset-failed"]);
    }

    #[test]
    fn the_network() {
        let has = |states| ids(&repairs_with(states).0).contains(&"network");
        assert!(has(&[("NetworkManager", "active")]) && has(&[("NetworkManager", "failed")]));
        assert!(!has(&[("NetworkManager", "inactive")]));
    }

    #[test]
    fn the_desktop() {
        let (_, pc, _, _folder) = repairs_with(&[("plasma-plasmashell", "active"), ("plasma-kwin_wayland", "active")]);
        let kde = System { desktop: "KDE".into(), ..system(Pm::Dnf) };
        let first = |pc: &Pc| ids(&recovery_fixes(pc, &kde))[..2].join(" ");
        assert_eq!(first(&pc), "plasma session-failed");
        assert_eq!(first(&pc.clone().with_env("XDG_SESSION_TYPE", "wayland")), "plasma kwin");
        // Plasma that was started without systemd
        let (_, pc, _, _folder) = repairs_with(&[("plasma-plasmashell", "inactive"), ("plasma-kwin_wayland", "inactive")]);
        assert_eq!(first(&pc.clone().with_env("XDG_SESSION_TYPE", "wayland")), "session-failed reset-failed");
    }

    #[test]
    fn no_rebuilding_where_it_cant_work() {
        let has = |pm, programs: &'static [&'static str]| {
            let (pc, ..) = pretend(move |cmd| programs.contains(&cmd).then_some((0, "")));
            ids(&recovery_fixes(&pc, &system(pm))).contains(&"boot-image")
        };
        assert!(has(Pm::Dnf, &["dracut"]) && has(Pm::Pacman, &["mkinitcpio"]));
        assert!(!has(Pm::Dnf, &[]) && !has(Pm::None, &["dracut"]));
        assert!(!has(Pm::Pacman, &["mkinitcpio", "limine-mkinitcpio"]) && !has(Pm::Zypper, &["dracut", "sdbootutil"]));
    }

    #[test]
    fn nvidia_only_with_something_to_build() {
        let has = |programs: &'static [&'static str], sources: &[&str]| {
            let (pc, ..) = pretend(move |cmd| programs.contains(&cmd).then_some((0, "")));
            sources.iter().for_each(|file| drop(pc.put(file, "")));
            nvidia_fix(&pc, &System { has_nvidia: true, ..system(Pm::Apt) }).is_some()
        };
        let source = "/usr/src/nvidia-580.95.05/dkms.conf";
        assert!(!has(&["dkms"], &[]) && has(&["dkms"], &[source]));
        assert!(!has(&["dkms", "akmods"], &[source])); // akmods goes first in the admin helper, and has nothing to build
        assert!(!has(&[], &[source]));
    }

    #[test]
    fn units_that_do_not_all_answer() {
        let (pc, ..) = pretend(|_| Some((0, "active")));
        assert_eq!(unit_states(&pc, &["a"], false), [("a", "active".to_string())]);
        assert!(unit_states(&pc, &["a", "b"], true).is_empty());
    }

    #[test]
    fn only_what_was_found_is_offered() {
        let (pc, ..) = pretend(|cmd| (cmd == "journalctl").then_some((0, "")));
        let offered = |pm, results: &[Report]| ids(&available_fixes(&pc, &system(pm), results).0).join(" ");
        assert_eq!(offered(Pm::None, &[]), "logs");
        assert_eq!(offered(Pm::Zypper, &[]), "upgrade clean logs verify");
        let mut found = Report::new("", Mark::Ok, "").suggest(["trim", "trim-now", "nothing-we-know"]);
        (found.facts.trash, found.facts.firmware) = (5, true);
        assert_eq!(offered(Pm::Apt, &[found.clone()]), "unneeded upgrade firmware clean logs trim trim-now trash verify");
        assert_eq!(available_fixes(&pc, &system(Pm::Apt), &[found]).1, BTreeSet::from(["trim".to_string(), "trim-now".into()]));
    }
}
