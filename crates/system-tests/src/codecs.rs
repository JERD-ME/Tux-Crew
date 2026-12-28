// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Installing packages with the admin helper, and all of the way from missing video codecs to a player that has them. It needs the internet.

use crew::codecs;
use crew::step::Mark;
use crew::system::{Pm, System};

use crate::bench::Bench;

/// What a desktop of this distribution would have, as far as it matters here.
fn a_desktop(b: &Bench, pm: Pm) -> bool {
    let cmd: &[&str] = match pm {
        Pm::Dnf => &["dnf", "-y", "install", "ffmpeg-free", "gstreamer1", "gstreamer1-plugins-good"],
        Pm::Zypper => &["zypper", "--non-interactive", "install", "--no-recommends", "ffmpeg", "gstreamer"],
        Pm::Apt => &["apt-get", "-y", "install", "--no-install-recommends", "libgstreamer1.0-0"],
        Pm::Pacman => &["pacman", "-S", "--noconfirm", "gstreamer"],
        Pm::None => return false,
    };
    let said = b.pc.ask(600.0, &[], cmd);
    if said.code != 0 {
        println!("{}\n{}", said.code, ending(&said.errors.lines().map(String::from).collect::<Vec<_>>()));
    }
    said.code == 0
}

fn ending(said: &[String]) -> String {
    said[said.len().saturating_sub(15)..].join("\n")
}

pub fn run(b: &mut Bench) {
    let system = System::detect(&b.pc);
    let (code, said) = b.ask("preview-install no-such-package-here");
    b.expect("what isn't there can't be installed", code == 1 && said.concat().contains("no-such-package-here can't be installed:"), &said);
    let (code, said) = b.ask("preview-install bash");
    b.expect("nothing to do for what is there", code == 0 && said.is_empty(), &said);
    let (code, said) = b.ask("preview-install no-such-package-here mc nor-this-one");
    let left_out = said.iter().filter(|line| line.starts_with("# no") && line.contains(" can't be installed: ")).count();
    b.expect("the others can still be installed", code == 0 && left_out == 2 && said.iter().any(|line| line.starts_with("mc  ")), &said);
    println!("{}", said.join("\n"));
    let (code, said) = b.ask("install no-such-package-here mc nor-this-one");
    b.expect("and are", code == 0 && b.pc.have("mc"), &said);

    let ready = a_desktop(b, system.pm);
    b.expect("a desktop", ready, ());
    let mut steps = vec![];
    for _ in 0..5 {
        let report = codecs::look(&b.pc, &system).remove(0);
        println!("{:?} {}\n{}", report.status, report.summary, report.details);
        let Some(fix) = report.fix else { break };
        println!("-> {} ({})\n{}", fix.title, fix.id, fix.note);
        if fix.has_preview {
            let (code, said) = b.ask(&format!("preview-{}", fix.id));
            println!("{}", said.join("\n"));
            b.expect("the list", code == 0 && !said.is_empty(), &said);
        }
        let (code, said) = b.ask(&fix.id);
        b.expect(&fix.id, code == 0, &said);
        if code != 0 {
            println!("{}", ending(&said));
            break;
        }
        steps.push(fix.id);
    }
    let report = codecs::look(&b.pc, &system).remove(0);
    b.expect("then nothing is missing", !steps.is_empty() && report.status == Mark::Ok, (&steps, &report.summary, &report.details));
    let can = b.sh(&["ffmpeg", "-hide_banner", "-v", "error", "-decoders"]);
    let has = |kind: &str| can.lines().any(|line| line.split_whitespace().nth(1) == Some(kind));
    b.expect("H.264, H.265 and AAC", ["h264", "hevc", "aac"].into_iter().all(has), can.lines().count());
}
