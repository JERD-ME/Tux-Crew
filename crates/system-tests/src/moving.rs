// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Moving to a new PC: a list with a source of other people and a package is saved, both go, and the list brings them back. It needs the internet.

use std::path::Path;

use crew::newpc;
use crew::system::{Pm, System};

use crate::bench::Bench;

const KEY: &str = "https://packages.microsoft.com/keys/microsoft.asc";
const OTHER_KEY: &str = "https://dl.google.com/linux/linux_signing_key.pub";

/// The file of the source, as somebody would have written it.
fn a_source(b: &Bench, pm: Pm) -> Option<&'static str> {
    let repo =
        format!("[code]\nname=Visual Studio Code\nbaseurl=https://packages.microsoft.com/yumrepos/vscode\nenabled=1\ngpgcheck=1\ngpgkey={KEY}\n");
    let (path, text) = match pm {
        Pm::Dnf => ("/etc/yum.repos.d/vscode.repo", repo),
        Pm::Zypper => ("/etc/zypp/repos.d/vscode.repo", repo),
        Pm::Apt => {
            b.sh(&["curl", "-fsS", "-o", "/usr/share/keyrings/microsoft.asc", KEY]);
            let options = format!("arch={} signed-by=/usr/share/keyrings/microsoft.asc", b.sh(&["dpkg", "--print-architecture"]).trim());
            ("/etc/apt/sources.list.d/vscode.list", format!("deb [{options}] https://packages.microsoft.com/repos/code stable main\n"))
        }
        Pm::Pacman | Pm::None => return None,
    };
    std::fs::write(path, text).ok()?;
    Some(path)
}

fn has_code(b: &Bench, pm: Pm) -> bool {
    let said = match pm {
        Pm::Dnf => b.sh(&["dnf", "-q", "--repo=code", "repoquery", "code"]),
        Pm::Zypper => b.sh(&["zypper", "--non-interactive", "search", "--repo", "code", "code"]),
        _ => b.sh(&["apt-cache", "policy", "code"]),
    };
    said.contains("code") && !said.contains("(none)\n  Version table:\n\n")
}

pub fn run(b: &mut Bench) {
    let system = System::detect(&b.pc);
    let pm = system.pm;
    let source = a_source(b, pm);
    for action in ["preview-install tree", "install tree"] {
        let (code, said) = b.ask(action);
        b.expect(action, code == 0, &said);
    }
    let list = Path::new("/root/list.json");
    let saved = newpc::save(&b.pc, &system, list);
    println!("{saved:?}");
    let text = std::fs::read_to_string(list).unwrap_or_default();
    b.expect("the list has the package", text.contains("\"tree\""), &text);
    if let Some(path) = source {
        b.expect("and the source", text.contains("packages.microsoft.com"), &text);
        let _ = std::fs::remove_file(path);
    }
    match pm {
        Pm::Dnf | Pm::Zypper => b.sh(&["rpm", "-e", "tree"]),
        Pm::Apt => b.sh(&["dpkg", "-r", "tree"]),
        _ => b.sh(&["pacman", "-R", "--noconfirm", "tree"]),
    };
    b.expect("the package is gone", !b.pc.have("tree"), ());
    let saved = match newpc::open(list) {
        Ok(saved) => saved,
        Err(why) => return b.expect("the list can be read", false, why),
    };
    for round in 0..2 {
        let found = match saved.missing(&b.pc, &system) {
            Ok(found) => found,
            Err(why) => return b.expect("it can be compared", false, why),
        };
        println!("{} here, by hand: {:?}", found.here, found.by_hand);
        let (steps, _) = newpc::steps(found.fixes);
        b.expect("one step", steps.len() == 1 || round == 1, steps.len());
        for fix in steps {
            println!("-> {} ({})\n{}", fix.title, &fix.id[..fix.id.len().min(200)], fix.note);
            if fix.has_preview {
                let (code, said) = b.ask(&format!("preview-{}", fix.id));
                b.expect("the list of packages", code == 0 && said.iter().any(|line| line.starts_with("tree  ")), &said);
            }
            let (code, said) = b.ask(&fix.id);
            println!("{}", said[said.len().saturating_sub(25)..].join("\n"));
            b.expect(&fix.title, code == 0, &said);
        }
    }
    b.expect("the package is back", b.pc.have("tree"), ());
    if source.is_none() {
        return;
    }
    b.expect("the source is back, with what is in it", has_code(b, pm), ());
    let missing = saved.missing(&b.pc, &system).map(|found| found.fixes.len());
    b.expect("nothing is missing any more", missing == Ok(0), &missing);
    if pm == Pm::Dnf || pm == Pm::Zypper {
        // nothing is there
        let nowhere = "https://packages.microsoft.com/yumrepos/tux-crew-nothing-is-here";
        let wrong = format!("add-source {} id=wrong name=dw== baseurl={nowhere} signed=packages key={KEY}", pm.word());
        let (code, said) = b.ask(&wrong);
        println!("{}", said.join("\n"));
        let folder = if pm == Pm::Dnf { "/etc/yum.repos.d" } else { "/etc/zypp/repos.d" };
        let left = b.sh(&["ls", folder, "/etc/pki/rpm-gpg"]);
        b.expect("not one that can't be read, and nothing is left of it", code == 1 && !left.contains("wrong"), (&said, &left));
    }
    if pm == Pm::Apt {
        // signed by somebody else
        let wrong =
            format!("add-source apt id=wrong name=dw== uri=https://packages.microsoft.com/repos/code suites=stable parts=main key={OTHER_KEY}");
        let (code, said) = b.ask(&wrong);
        println!("{}", said.join("\n"));
        let left = b.sh(&["ls", "/etc/apt/sources.list.d", "/etc/apt/keyrings"]);
        b.expect("not with the wrong key, and nothing is left of it", code == 1 && !left.contains("wrong"), (&said, &left));
    }
}
