// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Drives of a server over the network, with iscsiadm. The password for the server goes into the file that only root can read, where iscsiadm looks
//! for it: everybody can see the words of a command.

use crew_base::iscsi::{self, Session, Target};
use crew_base::secret::Secret;
use crew_base::{disk, ended};

use crate::erase::{let_go, why};
use crate::helper::{Helper, Step, WRONG};
use crate::own::Own;
use crate::run::How;
use crate::sources::done;

/// Where iscsiadm keeps what it knows.
const NODES: [&str; 2] = ["/var/lib/iscsi/nodes", "/etc/iscsi/nodes"];
/// One of these connects at the start of the PC.
const SERVICES: [&str; 3] = ["open-iscsi.service", "iscsi.service", "iscsid.service"];
/// What iscsiadm ends with when it was connected already.
const CONNECTED: i32 = 15;

/// iscsi find <address> | iscsi in <target> <portal> <start|-> [<name> <password>, in base64] | iscsi out|start|no-start|forget <target> <portal>
pub fn iscsi(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["iscsiadm"])?;
    match *words {
        ["find", host] => {
            let Some(host) = iscsi::address(host) else { return h.end(WRONG, "Refused: that isn't an address.") };
            let known = iscsi::listed(&h.ask(&["iscsiadm", "-m", "node"]).text());
            let how = How { join: true, limit: 60.0, ..How::default() };
            let said = h.ask_how(&["iscsiadm", "-m", "discovery", "-t", "sendtargets", "-p", &host, "-o", "new"], how);
            h.shown(&said);
            let found = iscsi::listed(&said.text());
            if !said.worked() || found.is_empty() {
                return h.end(ended::FAILED, "The server didn't name any drives. Is the address right, and does the server allow this PC?");
            }
            // with the settings of some systems, all of them would be connected at the next start
            for new in found.iter().filter(|one| !known.contains(one)) {
                at_start(h, new, false)?;
            }
            h.say("Connect one of them to use its drives.");
            Ok(())
        }
        ["in", name, portal, start @ ("start" | "-"), ref secret @ ..] => connect(h, &target(h, name, portal)?, start == "start", secret),
        ["out", name, portal] => disconnect(h, &target(h, name, portal)?),
        [how @ ("start" | "no-start"), name, portal] => at_start(h, &target(h, name, portal)?, how == "start"),
        ["forget", name, portal] => {
            let target = target(h, name, portal)?;
            if session(h, &target).is_some() {
                return h.end(WRONG, "Refused: it is connected. Disconnect it first.");
            }
            node(h, &target, &["-o", "delete"])
        }
        _ => h.unsupported(),
    }
}

fn target(h: &Helper, name: &str, portal: &str) -> Result<Target, i32> {
    let portal = iscsi::address(portal).filter(|_| iscsi::is_target(name));
    let Some(portal) = portal else { return h.end(WRONG, "Refused: that isn't the name of drives on a server.") };
    Ok(Target { name: name.into(), portal })
}

fn session(h: &Helper, target: &Target) -> Option<Session> {
    iscsi::sessions(&h.pc).into_iter().find(|one| one.target == *target)
}

fn node(h: &Helper, target: &Target, more: &[&str]) -> Step {
    h.step(&[&["iscsiadm", "-m", "node", "-T", &target.name, "-p", &target.portal], more].concat())
}

/// Writes the name and the password into the file of this target.
fn sign_in(h: &Helper, target: &Target, user: &str, password: &Secret) -> Step {
    let plain = |text: &str| (1..=255).contains(&text.len()) && !text.contains(char::is_control) && text.trim() == text;
    if !plain(user) || !plain(password.bare()) {
        return h.end(WRONG, "Refused: that can't be a name and a password.");
    }
    let Some(top) = NODES.into_iter().find(|path| h.pc.exists(format!("{path}/{}", target.name))) else {
        return h.end(WRONG, "Refused: this PC doesn't know these drives. Look for them first.");
    };
    let start = target.portal.rsplit_once(':').map(|(host, port)| format!("{},{port},", host.trim_matches(['[', ']']))).unwrap_or_default();
    let folder = done(h, Own::open(&h.pc, top).and_then(|top| top.folder(&target.name)))?;
    let mut wrote = false;
    for name in folder.names().into_iter().filter(|name| name.starts_with(&start)) {
        let portal = done(h, folder.folder(&name))?;
        for file in portal.names() {
            let text = done(h, portal.read(&file))?;
            let ours = |line: &str| {
                let name = line.split('=').next().unwrap_or_default().trim().strip_prefix("node.session.auth.");
                name.is_some_and(|name| ["authmethod", "username", "password"].contains(&name))
            };
            let old = text.lines().filter(|line| !ours(line));
            let mut lines: Vec<String> = old.map(String::from).collect();
            let new = ["authmethod = CHAP".into(), format!("username = {user}"), format!("password = {}", password.bare())];
            // before the end of the record
            let at = lines.iter().position(|line| line.starts_with("# END RECORD")).unwrap_or(lines.len());
            lines.splice(at..at, new.iter().map(|line| format!("node.session.auth.{line}")));
            done(h, portal.put(&file, 0o600, lines.join("\n") + "\n"))?;
            wrote = true;
        }
    }
    if wrote { Ok(()) } else { h.end(ended::FAILED, "The name and the password couldn't be stored.") }
}

fn connect(h: &Helper, target: &Target, start: bool, secret: &[&str]) -> Step {
    match *secret {
        [] => {} // what is stored counts
        [name, password] => {
            let (Some(name), Some(password)) = (Secret::from_word(name), Secret::from_word(password)) else { return h.unsupported() };
            sign_in(h, target, name.bare(), &password)?;
        }
        _ => return h.unsupported(),
    }
    let cmd = ["iscsiadm", "-m", "node", "-T", &target.name, "-p", &target.portal, "--login"];
    if ![0, CONNECTED].contains(&h.run_code(&cmd)) {
        return h.end(
            ended::FAILED,
            "It wasn't connected. The lines above say why. Does the server allow this PC, and are the name and the password right?",
        );
    }
    crate::erase::settle(h);
    match session(h, target).map(|one| one.disks).unwrap_or_default() {
        disks if disks.is_empty() => h.say("It is connected, but the server gives this PC no drive."),
        disks => h.say(format!("Connected. The drives are in the list now: {}", disks.join(", "))),
    }
    at_start(h, target, start)
}

fn at_start(h: &Helper, target: &Target, on: bool) -> Step {
    node(h, target, &["-o", "update", "-n", "node.startup", "-v", if on { "automatic" } else { "manual" }])?;
    if !on {
        return Ok(());
    }
    let there = SERVICES.into_iter().find(|name| ["/usr/lib", "/lib", "/etc"].iter().any(|top| h.pc.exists(format!("{top}/systemd/system/{name}"))));
    match there {
        Some(name) if h.systemd_says("is-enabled", name) || h.run(&["systemctl", "enable", name]) => Ok(()),
        _ => h.end(ended::PARTLY, "Needs you: the service that connects it at the start of the PC couldn't be turned on."),
    }
}

/// Only when nothing uses its drives any more.
fn disconnect(h: &Helper, target: &Target) -> Step {
    let Some(session) = session(h, target) else { return h.end(WRONG, "Refused: it isn't connected.") };
    let drives: Vec<_> = session.disks.iter().filter_map(|name| disk::one(&h.pc, name)).collect();
    for drive in &drives {
        if let Some(no) = drive.no.as_ref().filter(|no| !matches!(no, disk::No::ReadOnly | disk::No::AtStart(_) | disk::No::Known(_))) {
            return h.end(WRONG, format!("Refused: {}.", why(no)));
        }
    }
    for drive in &drives {
        let_go(h, &drive.places)?;
    }
    // the kernel knows of all that uses a drive, such as a pool of ZFS, which leaves no other trace
    for one in disk::all(&h.pc).iter().filter(|one| drives.iter().any(|drive| drive.name == one.drive)) {
        crate::erase::held(h, &one.name, &one.number)?;
    }
    node(h, target, &["--logout"])
}

/// look-iscsi: what the servers call this PC, and each known target with its portal and what happens at the start. Changes nothing.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    h.needs(&["iscsiadm"])?;
    let own = h.pc.read("/etc/iscsi/initiatorname.iscsi").unwrap_or_default();
    if let Some(name) = own.lines().find_map(|line| line.trim().strip_prefix("InitiatorName=")) {
        h.say(format!("name {}", name.trim()));
    }
    for one in iscsi::listed(&h.ask(&["iscsiadm", "-m", "node"]).text()) {
        let about = h.ask(&["iscsiadm", "-m", "node", "-T", &one.name, "-p", &one.portal, "-o", "show"]).text();
        let is = |line: &str| about.lines().any(|one| one.trim() == line);
        let start = if is("node.startup = automatic") { "start" } else { "-" };
        h.say(format!("{} {} {start}", one.name, one.portal));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use crew_base::base64;
    use crew_base::stick::made_up;

    const NAME: &str = "iqn.2003-01.org.example:files";
    const RECORD: &str = "# BEGIN RECORD 2.1.9\nnode.name = x\nnode.startup = manual\nnode.session.auth.authmethod = None\nnode.session.auth.chap_algs = MD5,SHA256\n# END RECORD\n";

    fn bench() -> Bench {
        let b = Bench::new();
        b.pc.put(&format!("/var/lib/iscsi/nodes/{NAME}/192.168.1.5,3260,1/default"), RECORD);
        b.pc.put("/usr/lib/systemd/system/iscsi.service", "");
        b.tells(&["iscsiadm", "umount", "udevadm"]);
        b.program("systemctl", "[ \"$1\" != is-enabled ] || exit 1; echo \"RAN systemctl $*\"");
        b
    }

    fn there(b: &Bench) {
        made_up::drive(&b.pc, "sdb", "session3", 60_062_500, 1);
        b.pc.put("/dev/sdb", "");
        b.pc.put("/dev/sdb1", "");
        iscsi::made_up::session(&b.pc, 3, &Target { name: NAME.into(), portal: "192.168.1.5:3260".into() }, &["sdb"]);
    }

    #[test]
    fn what_a_server_has() {
        let b = bench();
        b.program(
            "iscsiadm",
            &format!("case \"$*\" in '-m node') echo \"192.168.1.5:3260,1 {NAME}\";; *update*) echo \"RAN $*\";; *) echo \"192.168.1.5:3260,1 {NAME}\"; echo \"192.168.1.5:3260,1 {NAME}2\";; esac"),
        );
        assert_eq!(b.helper().act("iscsi find 192.168.1.5"), Ok(()));
        let new = format!("RAN -m node -T {NAME}2 -p 192.168.1.5:3260 -o update -n node.startup -v manual");
        assert_eq!(
            b.said(),
            format!("192.168.1.5:3260,1 {NAME}\n192.168.1.5:3260,1 {NAME}2\n{new}\nConnect one of them to use its drives.\n"),
            "the one that was known stays as it is"
        );
        b.program("iscsiadm", "echo cannot connect; exit 4");
        assert_eq!(b.helper().act("iscsi find nas"), Err(ended::FAILED));
        assert_eq!(b.helper().act("iscsi find -x"), Err(WRONG));
    }

    #[test]
    fn the_password_is_in_no_command() {
        let b = bench();
        there(&b);
        let word = |text: &str| base64::encode(text.as_bytes());
        let line = format!("iscsi in {NAME} 192.168.1.5:3260 start {} {}", word("alex"), word("secret words"));
        assert_eq!(b.helper().act(&line), Ok(()));
        let said = b.said();
        assert_eq!(
            said.lines().collect::<Vec<_>>(),
            [
                format!("RAN iscsiadm -m node -T {NAME} -p 192.168.1.5:3260 --login").as_str(),
                "RAN udevadm settle --timeout=20",
                "Connected. The drives are in the list now: sdb",
                &format!("RAN iscsiadm -m node -T {NAME} -p 192.168.1.5:3260 -o update -n node.startup -v automatic"),
                "RAN systemctl enable iscsi.service",
            ]
        );
        let file = format!("/var/lib/iscsi/nodes/{NAME}/192.168.1.5,3260,1/default");
        let with = "node.startup = manual\nnode.session.auth.chap_algs = MD5,SHA256\nnode.session.auth.authmethod = CHAP\nnode.session.auth.username = alex\nnode.session.auth.password = secret words\n# END RECORD\n";
        assert!(b.pc.read(&file).unwrap().ends_with(with));
        // without one, the old one stays
        assert_eq!(b.helper().act(&format!("iscsi in {NAME} 192.168.1.5:3260 -")), Ok(()));
        assert!(b.pc.read(&file).unwrap().ends_with(with));
        let bad = format!("iscsi in {NAME} 192.168.1.5:3260 - {} {}", word("a\nnode.x = y"), word("b"));
        assert_eq!(b.helper().act(&bad), Err(WRONG));
        assert_eq!(b.helper().act("iscsi in iqn.2003-01.org.example:other 192.168.1.5:3260 - YQ== Yg=="), Err(WRONG));
        assert_eq!(b.helper().act("iscsi in ../x 192.168.1.5:3260 -"), Err(WRONG));
    }

    #[test]
    fn it_only_goes_when_nothing_uses_it() {
        let b = bench();
        let line = |how: &str| format!("iscsi {how} {NAME} 192.168.1.5:3260");
        assert_eq!(b.helper().act(&line("out")), Err(WRONG));
        there(&b);
        assert_eq!(b.helper().act(&line("forget")), Err(WRONG));
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/srv/files")]);
        b.said();
        assert_eq!(b.helper().act(&line("out")), Err(WRONG));
        assert_eq!(b.said(), "Refused: the system uses it, at /srv/files.\n");
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/A")]);
        let mut h = b.helper();
        // nothing is deleted by that
        h.act(&format!("keep {}", crate::testing::words(&["f/run/media/alex/A/photos"]))).unwrap();
        // something that only the kernel knows of can hold a part of it, such as a pool of ZFS
        std::fs::remove_file(b.pc.path("/dev/sdb1")).unwrap();
        assert_eq!(h.act(&line("out")), Err(ended::FAILED));
        assert!(!b.said().contains("logout"));
        b.pc.put("/dev/sdb1", "");
        assert_eq!(h.act(&line("out")), Ok(()));
        assert_eq!(b.said(), format!("RAN umount /run/media/alex/A\nRAN iscsiadm -m node -T {NAME} -p 192.168.1.5:3260 --logout\n"));
    }

    #[test]
    fn what_only_root_sees() {
        let b = bench();
        b.pc.put("/etc/iscsi/initiatorname.iscsi", "## x\nInitiatorName=iqn.1994-05.com.example:pc\n");
        b.program("iscsiadm", &format!("[ $# -gt 2 ] && echo 'node.startup = automatic' || echo \"192.168.1.5:3260,1 {NAME}\""));
        assert_eq!(b.helper().act(iscsi::LOOK), Ok(()));
        assert_eq!(b.said(), format!("name iqn.1994-05.com.example:pc\n{NAME} 192.168.1.5:3260 start\n"));
    }
}
