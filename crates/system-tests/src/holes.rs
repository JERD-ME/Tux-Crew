// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Known security holes with the real package manager and the real lists of the distribution: as many as its own tools say, each with a package that is
//! installed. Needs the internet.

use std::collections::BTreeSet;

use crew::holes::{self, Weak};
use crew::system::{Pm, System, os_release};

use crate::bench::Bench;
use crate::distro::installed;

/// How many entries the system's own tools have, counted in another way than the app does it. None: nothing to compare with.
fn count(b: &Bench, pm: Pm) -> Option<usize> {
    let different = |cmd: &[&str], row: &dyn Fn(&str) -> Option<String>| b.sh(cmd).lines().filter_map(row).collect::<BTreeSet<_>>().len();
    let word = |line: &str, at: usize| line.split_whitespace().nth(at).map(String::from);
    Some(match pm {
        Pm::Dnf if b.sh(&["dnf", "--version"]).contains("dnf5") => {
            different(&["dnf", "-q", "advisory", "list", "--security"], &|line| word(line, 0).filter(|name| name.contains("-20")))
        }
        Pm::Dnf => different(&["dnf", "-q", "updateinfo", "list", "--security"], &|line| line.contains("/Sec.").then(|| word(line, 0))?),
        Pm::Zypper => {
            let all = ["zypper", "--non-interactive", "--no-refresh", "list-patches", "--category", "security"];
            different(&all, &|line| line.contains("| needed").then(|| Some(line.split('|').nth(1)?.trim().to_string()))?)
        }
        Pm::Pacman if b.pc.have("arch-audit") => different(&["arch-audit", "-q"], &|line| word(line, 0)),
        Pm::Apt if holes::is_whole(&b.pc, pm) => {
            let suite = os_release(&b.pc).get("VERSION_CODENAME").cloned()?;
            different(&["debsecan", "--suite", &suite], &|line| line.contains('-').then(|| word(line, 0))?)
        }
        _ => return None,
    })
}

pub fn run(b: &mut Bench) {
    let system = System::detect(&b.pc);
    let found = holes::look(&b.pc, &system);
    if let Err(why) = &found {
        println!("said: {why}");
    }
    let Ok(known) = found else {
        // a distribution without a list, or without the program that reads it
        let none = system.pm == Pm::Pacman && !b.pc.have("arch-audit") || found == Err(holes::none());
        return b.expect("there is a list, or the reason why not", none, system.pm);
    };
    println!("{}: {} entries, {} with an update, whole {}, gaps {:?}", known.source, known.all.len(), known.fixed(), known.whole, known.gaps);
    for one in known.all.iter().take(4) {
        let text: String = one.text.chars().take(90).collect();
        println!(
            "{:?} | {:?} | {:?} | {} | {text:?} | {}",
            one.packages,
            one.holes.iter().take(4).collect::<Vec<_>>(),
            one.severity,
            one.fixed,
            one.website
        );
    }
    if let Some(count) = count(b, system.pm) {
        let different = |of: fn(&Weak) -> &Vec<String>| known.all.iter().flat_map(of).collect::<BTreeSet<_>>().len();
        let ours = match known.source {
            "debsecan" => different(|one| &one.holes),
            "arch-audit" => different(|one| &one.packages),
            _ => known.all.len(),
        };
        b.expect("as many as the system's own tools say", ours == count, (ours, count));
    }
    let all = installed(b, system.pm);
    // a patch of openSUSE is named after the source, and arch-audit knows groups
    let strange: Vec<&String> = known.all.iter().flat_map(|one| &one.packages).filter(|name| !all.contains(*name)).collect();
    b.expect("only packages that are installed", system.pm == Pm::Zypper || strange.is_empty(), strange);
    b.expect("no entry without a number or a name", known.source == "apt" || known.all.iter().all(|one| !one.holes.is_empty()), "");
    b.expect(
        "each list has a severity, if it gives one",
        matches!(known.source, "apt" | "debsecan") || known.all.is_empty() || known.all.iter().any(|one| one.severity.is_some()),
        "",
    );
}
