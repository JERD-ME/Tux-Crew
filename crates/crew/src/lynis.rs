// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What Lynis thinks of the settings of the system. Its report is only for root, so it comes from the admin helper.

pub use crew_base::lynis::{DETAILS, LOOK, RUN, SKIP, is_test};

use crate::accounts::sections;
use crate::pc::Pc;

/// What Lynis thinks about one thing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Finding {
    /// The name of the test, with which it can be left out.
    pub test: String,
    pub text: String,
    pub details: String,
    pub solution: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Audit {
    /// As the report has it, in the time zone of the PC. Empty: there was none yet.
    pub at: String,
    /// Out of 100.
    pub score: Option<u8>,
    pub version: String,
    pub tests: u32,
    pub warnings: Vec<Finding>,
    pub suggestions: Vec<Finding>,
    /// Packages with known holes, where Lynis has a program to ask about that.
    pub holes: Vec<String>,
    /// What the user leaves out.
    pub skipped: Vec<String>,
    /// What the settings of the distribution leave out.
    pub always_skipped: Vec<String>,
}

pub fn any(pc: &Pc) -> bool {
    pc.have("lynis")
}

/// Where its makers explain a test.
pub fn website(test: &str) -> String {
    format!("https://cisofy.com/lynis/controls/{}/", test.split(':').next().unwrap_or_default())
}

/// "SSH-7408|Consider hardening SSH configuration|AllowTcpForwarding (set YES to NO)|-|". A dash stands for nothing.
fn finding(text: &str) -> Finding {
    let mut parts = text.split('|').map(|part| if matches!(part, "-" | "text:-") { "" } else { part.strip_prefix("text:").unwrap_or(part) }.trim());
    let mut next = || parts.next().unwrap_or_default().to_string();
    Finding { test: next(), text: next(), details: next(), solution: next() }
}

pub fn read<S: AsRef<str>>(lines: &[S]) -> Audit {
    let mut audit = Audit::default();
    for (name, body) in sections(lines) {
        let names = || body.iter().filter(|line| !line.is_empty()).map(|line| line.to_string()).collect();
        match name {
            "skipped" => audit.skipped = names(),
            "always-skipped" => audit.always_skipped = names(),
            "report" => {
                for (key, value) in body.iter().filter_map(|line| line.split_once('=')) {
                    match key {
                        "warning[]" => audit.warnings.push(finding(value)),
                        "suggestion[]" => audit.suggestions.push(finding(value)),
                        "vulnerable_package[]" => audit.holes.push(value.trim_matches('|').into()),
                        "hardening_index" => audit.score = value.trim().parse().ok(),
                        "lynis_version" => audit.version = value.trim().into(),
                        "lynis_tests_done" => audit.tests = value.trim().parse().unwrap_or(0),
                        "report_datetime_start" if audit.at.is_empty() => audit.at = value.trim().into(),
                        "report_datetime_end" => audit.at = value.trim().into(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    audit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report() {
        let said = "@@ report\nlynis_version=3.1.4\nreport_datetime_start=2026-12-31 21:00:00\nwarning[]=FIRE-4512|iptables module(s) loaded, but no rules active|-|-|\n\
suggestion[]=SSH-7408|Consider hardening SSH configuration|AllowTcpForwarding (set YES to NO)|-|\nsuggestion[]=BOOT-5264|Consider it|Run it|text:See a=b|\n\
vulnerable_package[]=libfoo|1.0|\nlynis_tests_done=250\nhardening_index=66\nreport_datetime_end=2026-12-31 21:00:26\n@@ skipped\nSSH-7408:loglevel\n@@ always-skipped\n";
        let audit = read(&said.lines().collect::<Vec<_>>());
        assert_eq!((audit.score, audit.tests, &audit.at[..], &audit.version[..]), (Some(66), 250, "2026-12-31 21:00:26", "3.1.4"));
        let one = Finding { test: "FIRE-4512".into(), text: "iptables module(s) loaded, but no rules active".into(), ..Finding::default() };
        assert_eq!(audit.warnings, [one]);
        assert_eq!((&audit.suggestions[0].details[..], &audit.suggestions[1].solution[..]), ("AllowTcpForwarding (set YES to NO)", "See a=b"));
        assert_eq!(
            (audit.holes, audit.skipped, audit.always_skipped.len()),
            (vec!["libfoo|1.0".to_string()], vec!["SSH-7408:loglevel".to_string()], 0)
        );
        // nothing was looked at yet
        let none = read(&["@@ skipped", "@@ always-skipped"]);
        assert_eq!((none.score, none.at.is_empty()), (None, true));
        assert_eq!(website("SSH-7408:loglevel"), "https://cisofy.com/lynis/controls/SSH-7408/");
    }
}
