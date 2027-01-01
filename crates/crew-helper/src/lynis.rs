// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Lynis goes through the settings of the system. It only looks, and writes what it thinks into a report that only root can read.

use std::path::Path;
use std::time::Duration;

use crew_base::ended;
use crew_base::lynis::is_test;
use crew_base::text::reason;
use nix::sys::signal::Signal;

use crate::helper::{Helper, Step, WRONG};
use crate::look::{harmless, last_lines};
use crate::own::Own;
use crate::run::end_group;

const REPORT: &str = "/var/log/lynis-report.dat";
const FOLDER: &str = "/etc/lynis";
/// Where the user's own settings belong. An update of Lynis leaves this file alone.
const OWN: &str = "custom.prf";
const GIVEN: &str = "default.prf";

/// The rest of the report is about the PC itself, such as its addresses and accounts, and isn't needed.
const WANTED: [&str; 8] = [
    "warning[]=",
    "suggestion[]=",
    "vulnerable_package[]=",
    "hardening_index=",
    "lynis_version=",
    "lynis_tests_done=",
    "report_datetime_start=",
    "report_datetime_end=",
];

/// The tests that a file with settings leaves out.
fn skipped(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(|line| line.trim().strip_prefix("skip-test=")).map(str::trim).filter(|name| is_test(name))
}

fn settings(h: &Helper, name: &str) -> String {
    h.pc.read(Path::new(FOLDER).join(name)).unwrap_or_default()
}

/// look-lynis: what the last audit found.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    if let Some(text) = last_lines(&h.pc, REPORT, 100_000) {
        h.say("@@ report");
        let text = String::from_utf8_lossy(&text);
        for line in text.lines().filter(|line| WANTED.iter().any(|key| line.starts_with(key))) {
            h.say(harmless(line.as_bytes()));
        }
    }
    h.say("@@ skipped");
    skipped(&settings(h, OWN)).for_each(|name| h.say(name));
    h.say("@@ always-skipped");
    skipped(&settings(h, GIVEN)).for_each(|name| h.say(name));
    Ok(())
}

pub fn run(h: &mut Helper, _: &[&str]) -> Step {
    h.needs(&["lynis"])?;
    let before = begun(h);
    let Some(mut child) = h.begin(&["lynis", "audit", "system", "--quick", "--no-colors"]) else { return Err(ended::FAILED) };
    let stop = &mut |_: &Helper, child: &std::process::Child, _| {
        end_group(child, Signal::SIGINT);
        true
    };
    match h.watch(&mut child, Duration::from_secs(60), &mut |_, _| (), stop) {
        (_, true) => Err(ended::STOPPED),
        // 78: it had something to warn about, and that is no failure. The report of the last audit stays there when this one doesn't get that far
        (0 | 78, _) if finished(h) && begun(h) != before => Ok(()),
        _ => h.end(ended::FAILED, "The audit didn't get to its end. What stands above says why."),
    }
}

/// When the audit of the report began.
fn begun(h: &Helper) -> Option<String> {
    h.pc.read(REPORT)?.lines().find_map(|line| line.strip_prefix("report_datetime_start=")).map(String::from)
}

/// The last thing that it writes into the report.
fn finished(h: &Helper) -> bool {
    h.pc.read(REPORT).is_some_and(|text| text.lines().any(|line| line.starts_with("hardening_index=")))
}

pub fn details(h: &mut Helper, words: &[&str]) -> Step {
    let [name] = *words else { return h.unsupported() };
    if !is_test(name) {
        return h.end(WRONG, "Refused: that isn't a test of Lynis.");
    }
    h.needs(&["lynis"])?;
    let name = name.split(':').next().unwrap_or(name);
    if h.show(&["lynis", "show", "details", name]) { Ok(()) } else { Err(ended::FAILED) }
}

pub fn skip(h: &mut Helper, words: &[&str]) -> Step {
    let [name, on @ ("on" | "off")] = *words else { return h.unsupported() };
    if !is_test(name) {
        return h.end(WRONG, "Refused: that isn't a test of Lynis.");
    }
    let path = Path::new(FOLDER).join(OWN);
    h.spare(&[&path])?;
    let folder = Own::open(&h.pc, FOLDER).or_else(|e| h.end(ended::FAILED, format!("{FOLDER}: {}. Nothing has changed.", reason(&e))))?;
    let text = if folder.has(OWN) {
        folder.read(OWN).or_else(|e| h.end(ended::FAILED, format!("{}: {}", path.display(), reason(&e))))?
    } else {
        String::new()
    };
    let is_it = |line: &str| line.trim().strip_prefix("skip-test=").is_some_and(|rest| rest.trim() == name);
    let mut lines: Vec<&str> = text.lines().filter(|line| !is_it(line)).collect();
    let line = format!("skip-test={name}");
    if on == "on" {
        lines.push(&line);
    }
    let new = lines.iter().map(|line| format!("{line}\n")).collect::<String>();
    let done = match folder.has(OWN) {
        true if new.is_empty() => folder.remove(OWN),
        true => folder.replace(OWN, new), // a key for the paid Lynis can stand in it
        false => folder.put(OWN, 0o644, new),
    };
    if let Err(e) = done {
        return h.end(ended::FAILED, format!("{}: {}. Nothing has changed.", path.display(), reason(&e)));
    }
    h.say(format!("{}: {line}", if on == "on" { format!("Written into {}", path.display()) } else { format!("Taken out of {}", path.display()) }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const TEXT: &str = "# Lynis Report\nreport_version_major=1\nhostname=mypc\nnetwork_ipv4_address[]=192.0.2.5\nwarning[]=LOGG-2138|klogd is not running|-|-|\nsuggestion[]=BANN-7126|Add a legal banner to /etc/issue|-|text:x|\nhardening_index=69\n";

    #[test]
    fn what_the_last_audit_found() {
        let b = Bench::new();
        let mut h = b.helper();
        h.act("look-lynis").unwrap();
        assert_eq!(b.said(), "@@ skipped\n@@ always-skipped\n");
        b.pc.put(REPORT, TEXT);
        b.pc.put("/etc/lynis/custom.prf", "# mine\nskip-test=SSH-7408:loglevel\n skip-test=KRNL-5820\nskip-test=$(x)\n");
        b.pc.put("/etc/lynis/default.prf", "#skip-test=SSH-1\nskip-test=PKGS-7420\n");
        h.act("look-lynis").unwrap();
        assert_eq!(
            b.said(),
            "@@ report\nwarning[]=LOGG-2138|klogd is not running|-|-|\nsuggestion[]=BANN-7126|Add a legal banner to /etc/issue|-|text:x|\nhardening_index=69\n@@ skipped\nSSH-7408:loglevel\nKRNL-5820\n@@ always-skipped\nPKGS-7420\n"
        );
    }

    #[test]
    fn an_audit() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("lynis-run"), Err(ended::MISSING));
        let file = b.pc.put(REPORT, "lynis_version=3\n");
        b.program("lynis", "echo \"RAN $*\"; exit 0");
        assert_eq!(h.act("lynis-run"), Err(ended::FAILED));
        let new = |code: i32| format!("echo \"RAN $*\"; printf 'report_datetime_start=b\\nhardening_index=70\\n' > {}; exit {code}", file.display());
        for (script, end) in [(new(78), Ok(())), (new(0), Err(ended::FAILED)), ("exit 0".into(), Err(ended::FAILED)), (new(1), Err(ended::FAILED))] {
            // the second one finds its own report, and the third the one of an older audit: it wrote none itself
            assert_eq!(
                {
                    b.program("lynis", &script);
                    h.act("lynis-run")
                },
                end,
                "{script}"
            );
        }
        b.pc.put(REPORT, "report_datetime_start=a\nhardening_index=69\n");
        b.program("lynis", &new(0));
        b.said();
        assert_eq!(h.act("lynis-run"), Ok(()));
        assert_eq!(b.said(), "RAN audit system --quick --no-colors\n");
        b.program("lynis", "echo \"RAN $*\"; exit 1");
        assert_eq!(h.act("lynis-details SSH-7408:loglevel"), Err(ended::FAILED));
        assert_eq!(b.said(), "RAN show details SSH-7408\n");
        for wrong in ["--help", "SSH-7408;x", "x"] {
            assert_eq!(h.act(&format!("lynis-details {wrong}")), Err(WRONG));
            assert_eq!(h.act(&format!("lynis-skip {wrong} on")), Err(WRONG));
        }
        b.program("lynis", "trap 'exit 1' INT; while :; do /bin/sleep 0.05; done");
        b.says("cancel");
        assert_eq!(h.act("lynis-run"), Err(ended::STOPPED));
    }

    #[test]
    fn a_test_is_left_out_and_comes_back() {
        const FILE: &str = "/etc/lynis/custom.prf";
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("lynis-skip SSH-7408 on"), Err(ended::FAILED));
        b.pc.put("/etc/lynis/default.prf", "x");
        assert_eq!(h.act("lynis-skip SSH-7408 on"), Ok(()));
        assert_eq!(h.act("lynis-skip SSH-7408 on"), Ok(()));
        assert_eq!(b.pc.read(FILE).unwrap(), "skip-test=SSH-7408\n");
        b.pc.put(FILE, "# mine\nskip-test=SSH-7408\nskip-test=SSH-7408:x\ncolors=yes");
        let closed = std::os::unix::fs::PermissionsExt::from_mode(0o600);
        std::fs::set_permissions(b.pc.path(FILE), closed).unwrap();
        assert_eq!(h.act("lynis-skip SSH-7408 off"), Ok(()));
        assert_eq!(b.pc.read(FILE).unwrap(), "# mine\nskip-test=SSH-7408:x\ncolors=yes\n");
        assert_eq!(std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(b.pc.path(FILE)).unwrap()) & 0o777, 0o600);
        b.pc.put(FILE, "skip-test=SSH-7408\n");
        assert_eq!(h.act("lynis-skip SSH-7408 off"), Ok(()));
        assert!(!b.pc.exists(FILE));
    }
}
