// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Comparing all installed files with their packages.

use crew_base::ended;
use crew_base::system::Pm;

use crate::helper::{Helper, Step};
use crate::removals::on_the_disk;
use crate::run::How;

/// So many packages at a time, and the app hears after each batch how far it is.
const BATCH: usize = 40;

/// What a line about a file becomes. None: it isn't about something that is wrong. Config files are left out, because you may edit them.
fn remark(pm: Pm, line: &str) -> Option<String> {
    if pm == Pm::Pacman {
        // it says "package /path", and only for files that are gone. Their contents are not compared
        let (package, path) = line.split_once(' ')?;
        return (!package.is_empty() && path.starts_with('/')).then(|| format!("missing     {path}"));
    }
    let mut words = line.split_whitespace();
    let (first, second) = (words.next()?, words.next()?);
    let config = second == "c" && words.next().is_some();
    // rpm has a ? in the place of the 5 when it couldn't read the file to compare it. dpkg has them everywhere
    let unread = pm != Pm::Apt && first.as_bytes().get(2) == Some(&b'?');
    let wrong = pm == Pm::Apt || first.contains('5') || first.starts_with("missing") || unread;
    (!config && wrong).then(|| line.into())
}

/// Prints the raw list. The app sorts and explains it.
pub fn verify(h: &mut Helper, _: &[&str]) -> Step {
    let (list, check): (&[&str], &[&str]) = match h.pm {
        Pm::Dnf | Pm::Zypper if h.have("rpm") => (&["rpm", "-qa"], &["rpm", "-V", "--nodeps"]),
        Pm::Apt => (&["dpkg-query", "-W", "-f", "${db:Status-Abbrev} ${binary:Package}\\n"], &["dpkg", "--verify"]),
        Pm::Pacman => (&["pacman", "-Qq"], &["pacman", "-Qkq"]),
        _ => return h.unsupported(),
    };
    let said = h.ask(list);
    let mut names: Vec<String> = match h.pm {
        Pm::Apt => said.lines().iter().filter_map(|line| on_the_disk(line).map(String::from)).collect(),
        _ => said.lines().into_iter().filter(|n| !n.starts_with("gpg-pubkey")).collect(),
    };
    names.retain(|n| !n.starts_with('-'));
    if names.is_empty() || !said.worked() {
        // with only a part of them, nothing could be said about the rest
        h.out.lines(String::from_utf8_lossy(&said.errors).lines());
        return Err(ended::FAILED); // every system has packages
    }
    if h.pm != Pm::Apt {
        names.sort_unstable();
    }
    let mut end = Ok(());
    for (n, batch) in names.chunks(BATCH).enumerate() {
        h.tell("COUNT", &format!("{} {}", n * BATCH, names.len()));
        let cmd: Vec<&str> = check.iter().copied().chain(batch.iter().map(String::as_str)).collect();
        // it only reads, so a shutdown doesn't have to wait for it
        let said = h.ask_how(&cmd, How { limit: 1800.0, ends_with_pc: true, ..How::default() });
        if h.ending() {
            return Err(ended::STOPPED);
        }
        h.out.lines(said.lines().iter().filter_map(|line| remark(h.pm, line)));
        // it also ends with an error when it found something
        if said.silent() || !said.worked() && said.lines().is_empty() && !said.errors.trim_ascii().is_empty() {
            h.out.lines(String::from_utf8_lossy(&said.errors).lines().last());
            h.say("The check broke off, so not every package was looked at.");
            end = Err(ended::FAILED);
        }
    }
    h.tell("COUNT", &format!("{0} {0}", names.len()));
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn verify_with_pacman() {
        // it names only files that are gone, and the app must not call them changed
        let b = Bench::new();
        b.program(
            "pacman",
            "if [ \"$1\" = -Qq ]; then echo git; echo man-db; else echo 'git /usr/share/doc/git/READ ME'; echo 'man-db /usr/share/man/x.gz'; echo note; fi",
        );
        let mut h = b.helper();
        h.pm = Pm::Pacman;
        assert_eq!(h.act("verify"), Ok(()));
        assert_eq!(b.said(), "missing     /usr/share/doc/git/READ ME\nmissing     /usr/share/man/x.gz\n");
        assert_eq!(b.told(), "@COUNT 0 2\n@COUNT 2 2\n");
    }

    #[test]
    fn verify_with_rpm_and_dpkg() {
        let b = Bench::new();
        let rows =
            "S.5....T.  c /etc/mine\\nS.5....T.    /usr/bin/one\\n.......T.    /usr/bin/two\\nmissing     /usr/bin/three\\nmissing   c /etc/gone\\n";
        b.program(
            "rpm",
            &format!("[ \"$1\" = -qa ] && {{ echo gpg-pubkey-1; /usr/bin/seq 1 90; }} || {{ [ \"$3\" != 1 ] || printf '{rows}'; echo ask >&2; }}"),
        );
        b.program("dpkg-query", "printf 'hi  bash\\nrc  gone\\nun  never\\nii  libc6:amd64\\n'");
        b.program("dpkg", "echo \"RAN $*\"; printf '??5??????   /usr/bin/x\\n??5?????? c /etc/y\\n'");
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        assert_eq!((h.act("verify"), b.said()), (Ok(()), "S.5....T.    /usr/bin/one\nmissing     /usr/bin/three\n".into()));
        assert_eq!(b.told(), "@COUNT 0 90\n@COUNT 40 90\n@COUNT 80 90\n@COUNT 90 90\n");
        h.pm = Pm::Apt;
        assert_eq!((h.act("verify"), b.said()), (Ok(()), "RAN --verify bash libc6:amd64\n??5??????   /usr/bin/x\n".into()));
        h.pm = Pm::None;
        assert_eq!(h.act("verify"), Err(ended::MISSING));
    }

    #[test]
    fn verify_without_a_list() {
        let b = Bench::new();
        b.program("rpm", "echo 'no database' >&2; exit 1");
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        assert_eq!((h.act("verify"), b.said()), (Err(ended::FAILED), "no database\n".into()));
        b.program("rpm", "echo bash; echo 'broken off' >&2; exit 1");
        assert_eq!((h.act("verify"), b.said()), (Err(ended::FAILED), "broken off\n".into()));
    }

    #[test]
    fn a_check_that_breaks_off() {
        let b = Bench::new();
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        let mut run = |checks: &str| {
            b.program("rpm", &format!("[ \"$1\" != -qa ] || {{ echo bash; exit 0; }}; {checks}"));
            (h.act("verify"), b.said())
        };
        let broken = "The check broke off, so not every package was looked at.\n";
        assert_eq!(run("kill -9 $$"), (Err(ended::FAILED), broken.into()));
        assert_eq!(run("echo 'error: db5' >&2; exit 1"), (Err(ended::FAILED), format!("error: db5\n{broken}")));
        // a file on a damaged disk
        assert_eq!(run("echo '..?......    /usr/lib64/libssl.so.3'; exit 1"), (Ok(()), "..?......    /usr/lib64/libssl.so.3\n".into()));
        assert_eq!(run("echo '.......T.    /usr/bin/two'; exit 1"), (Ok(()), String::new()));
    }

    #[test]
    fn a_shutdown_ends_the_comparison() {
        let b = Bench::new();
        b.program("rpm", "[ \"$1\" = -qa ] && echo bash || /bin/sleep 30");
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        let begun = std::time::Instant::now();
        std::thread::scope(|s| {
            let ending = b.ending();
            s.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                ending.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            assert_eq!(h.act("verify"), Err(ended::STOPPED));
        });
        assert!(begun.elapsed().as_secs() < 10);
    }
}
