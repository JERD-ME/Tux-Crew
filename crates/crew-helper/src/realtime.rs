// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Turns on ClamAV's look at files as they are opened: the service that knows the viruses, and a unit of our own for the program that waits for files.
//! What it takes for that is written down, so that turning it off leaves nothing behind.

use std::path::Path;
use std::time::Duration;

use crew_base::realtime::{self, FILE, FOLDER, LOG, PROGRAM, SERVICES, SETTINGS, Setup, UNIT, can_watch, setting};
use crew_base::text::reason;
use crew_base::{base64, ended, names, system};
use nix::unistd::{Gid, Group, Uid, User, chown};

use crate::helper::{Helper, Step, WRONG};
use crate::own::Own;
use crate::run::How;

const UNITS: &str = "/etc/systemd/system";
const ROOM: &str = "/var/lib/tux-crew";
/// What was changed for this and has to go back.
const NOTE: &str = "realtime";
/// Keeps the log small.
const ROTATE: (&str, &str) = ("/etc/logrotate.d", "tux-crew-realtime");
/// SELinux only lets the service read files of users while this is on.
const SWITCH: &str = "antivirus_can_scan_system";
/// Fedora leaves the place where the service listens to whoever sets it up.
const SOCKET: &str = "LocalSocket /run/clamd.scan/clamd.sock";

/// The service, with its settings.
struct Daemon {
    unit: &'static str,
    settings: &'static str,
    text: String,
}

fn daemon(h: &Helper) -> Option<Daemon> {
    let unit = SERVICES.into_iter().find(|unit| {
        let file = unit.split_once('@').map_or(unit.to_string(), |(name, _)| format!("{name}@.service"));
        ["/usr/lib/systemd/system", "/lib/systemd/system", UNITS].iter().any(|folder| h.pc.exists(format!("{folder}/{file}")))
    })?;
    let (settings, text) = realtime::settings(&h.pc)?;
    Some(Daemon { unit, settings, text })
}

fn folders<'a>(h: &Helper, words: &[&'a str]) -> Result<Vec<String>, i32> {
    let one = |word: &&'a str| {
        let path = base64::decode(word).and_then(|path| String::from_utf8(path).ok()).filter(|path| can_watch(path));
        let Some(path) = path else { return h.end(WRONG, "Refused: ClamAV can't look after that folder.") };
        let path = path.trim_end_matches('/').to_string();
        // a link could lead anywhere
        let is_it = std::fs::canonicalize(h.pc.path(&path)).is_ok_and(|real| real.as_os_str() == h.pc.path(&path).as_os_str() && real.is_dir());
        if is_it {
            Ok(path)
        } else {
            h.end(ended::MISSING, format!("{path} isn't a folder, or it is a link to another place. Choose the folder itself."))
        }
    };
    words.iter().map(one).collect()
}

/// realtime on <tell|block> <folder>... [not <folder>...] | realtime off
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    if !system::has_systemd(&h.pc) {
        return h.unsupported();
    }
    match *words {
        ["off"] => off(h),
        ["on", how @ ("tell" | "block"), ref rest @ ..] if !rest.is_empty() => {
            let (yes, no) = rest.iter().position(|word| *word == "not").map_or((rest, &[][..]), |at| (&rest[..at], &rest[at + 1..]));
            h.needs(&[PROGRAM])?;
            let setup = Setup { folders: folders(h, yes)?, without: folders(h, no)?, blocks: how == "block" };
            if setup.folders.is_empty() {
                return h.unsupported();
            }
            let new = !h.pc.exists(format!("{UNITS}/{UNIT}"));
            for file in [&format!("{UNITS}/{UNIT}"), &format!("{FOLDER}/{FILE}"), &format!("{}/{}", ROTATE.0, ROTATE.1)] {
                h.spare(&[Path::new(file)])?;
            }
            on(h, &setup).inspect_err(|code| {
                let begun = !note(h).is_empty() || h.pc.exists(format!("{FOLDER}/{FILE}"));
                if new && begun && *code != ended::PARTLY {
                    let _ = off(h); // what doesn't work stays off
                }
            })
        }
        _ => h.unsupported(),
    }
}

fn settings(daemon: &Daemon, setup: &Setup) -> String {
    let user = setting(&daemon.text, "User").unwrap_or("clamav");
    let socket = setting(&daemon.text, "LocalSocket").unwrap_or_else(|| SOCKET.split_once(' ').expect("two words").1);
    let largest = realtime::largest_mb(&daemon.text);
    let mut text = format!(
        "# Written by {}: what ClamAV looks at as it is opened. The page \"Virus scan\" changes this file.\nLocalSocket {socket}\n\
         OnAccessPrevention {}\nOnAccessExtraScanning yes\nOnAccessExcludeRootUID yes\nOnAccessExcludeUname {user}\nOnAccessMaxFileSize {largest}M\n\
         LogTime yes\nLogFileMaxSize 0\n",
        names::NAME,
        if setup.blocks { "yes" } else { "no" },
    );
    for (key, paths) in [("OnAccessIncludePath", &setup.folders), ("OnAccessExcludePath", &setup.without)] {
        paths.iter().for_each(|path| text += &if path.contains(' ') { format!("{key} \"{path}\"\n") } else { format!("{key} {path}\n") });
    }
    text
}

fn unit(h: &Helper, daemon: &Daemon) -> String {
    let program = h.pc.which(PROGRAM).map_or_else(|| format!("/usr/sbin/{PROGRAM}"), |path| h.pc.shown(&path).display().to_string());
    format!(
        "# Written by {name}. Turning the protection off on the page \"Virus scan\" deletes this file.\n[Unit]\n\
         Description={name}: ClamAV looks at files as they are opened\nWants={service}\nAfter={service}\n\n[Service]\n\
         ExecStart={program} --foreground --fdpass --wait --ping=120:5 --config-file={FOLDER}/{FILE} --log={LOG}\nRestart=on-failure\nRestartSec=30\n\n\
         [Install]\nWantedBy=multi-user.target\n",
        name = names::NAME,
        service = daemon.unit,
    )
}

fn put(h: &Helper, folder: &str, name: &str, text: impl AsRef<[u8]>) -> Step {
    let path = Path::new(folder).join(name);
    // those of the system stay as open or closed as they are
    let place = if folder == FOLDER { Own::made(&h.pc, folder) } else { Own::found(&h.pc, folder) };
    place.and_then(|own| own.put(name, 0o644, text)).or_else(|e| h.end(ended::FAILED, format!("{}: {}", path.display(), reason(&e))))?;
    h.say(format!("Written: {}", path.display()));
    Ok(())
}

fn note(h: &Helper) -> Vec<String> {
    let text = Own::open(&h.pc, ROOM).and_then(|room| room.read(NOTE)).unwrap_or_default();
    text.lines().map(String::from).collect()
}

/// Something was changed for this. Written before it is done: what is in there and never happened does no harm later.
fn remember(h: &Helper, what: &str) -> Step {
    let mut all = note(h);
    if !all.iter().any(|one| one == what) {
        all.push(what.into());
        let done = Own::made(&h.pc, ROOM).and_then(|room| room.put(NOTE, 0o600, all.join("\n") + "\n"));
        done.or_else(|e| h.end(ended::FAILED, format!("{ROOM}/{NOTE}: {}. Nothing else has changed.", reason(&e))))?;
    }
    Ok(())
}

/// The log is for root, and for the person who asked for this.
fn log(h: &Helper) -> Step {
    let (folder, name) = LOG.rsplit_once('/').expect("a path");
    let put = |folder: std::io::Result<Own>| folder.and_then(|folder| if folder.has(name) { Ok(()) } else { folder.put(name, 0o640, "") });
    put(Own::made(&h.pc, folder)).or_else(|e| h.end(ended::FAILED, format!("{LOG}: {}", reason(&e))))?;
    // without this, only root sees what it finds
    if let Some(user) = h.user.and_then(|id| User::from_uid(Uid::from_raw(id)).ok().flatten()) {
        let gid = Gid::from_raw(user.gid.as_raw());
        if is_alone(&user.name, Group::from_gid(gid).ok().flatten().as_ref()) {
            let _ = chown(&h.pc.path(LOG), None, Some(gid));
        } else if h.have("setfacl") {
            // in some distributions, all accounts share one group
            let _ = h.run(&["setfacl", "-m", &format!("u:{}:r", user.uid), LOG]);
        }
    }
    Ok(())
}

/// Is this a group with nobody else in it?
fn is_alone(name: &str, group: Option<&Group>) -> bool {
    group.is_some_and(|group| group.name == name && group.mem.iter().all(|other| other == name))
}

fn on(h: &mut Helper, setup: &Setup) -> Step {
    let Some(daemon) = daemon(h) else {
        return h.end(
            ended::MISSING,
            "ClamAV has no service on this PC, or it has no settings. It is often in a package of its own, such as clamav-daemon or clamd.",
        );
    };
    // the one that is called bytecode knows no viruses
    let is_list = |path: &std::path::PathBuf| {
        let end = path.extension().and_then(|end| end.to_str()).unwrap_or_default();
        ["cvd", "cld", "ndb", "ldb", "hdb", "hsb"].contains(&end) && path.file_stem().is_some_and(|name| name != "bytecode")
    };
    if !h.pc.list("/var/lib/clamav").iter().any(is_list) {
        return h.end(ended::MISSING, "ClamAV has no list of known viruses yet. Update the list first.");
    }
    if !h.systemd_says("is-enabled", daemon.unit) {
        remember(h, &format!("service {}", daemon.unit))?;
    }
    // one that runs already goes on without what is written here, until it starts again
    let again = setting(&daemon.text, "LocalSocket").is_none() && h.systemd_says("is-active", daemon.unit);
    if setting(&daemon.text, "LocalSocket").is_none() {
        remember(h, &format!("socket {}", daemon.settings))?;
        let (folder, name) = daemon.settings.rsplit_once('/').expect("a path");
        h.spare(&[Path::new(daemon.settings)])?;
        let end = if daemon.text.is_empty() || daemon.text.ends_with('\n') { "" } else { "\n" };
        let text = format!("{}{end}{SOCKET}\n", daemon.text);
        let done = Own::open(&h.pc, folder).and_then(|own| own.replace(name, text));
        done.or_else(|e| h.end(ended::FAILED, format!("{}: {}", daemon.settings, reason(&e))))?;
        h.say(format!("Written into {}: {SOCKET}", daemon.settings));
    }
    if h.have("getsebool") && h.ask(&["getsebool", SWITCH]).text().trim_end().ends_with("off") {
        remember(h, &format!("switch {SWITCH}"))?;
        h.step(&["setsebool", "-P", SWITCH, "on"])?;
    }
    log(h)?;
    put(h, FOLDER, FILE, settings(&daemon, setup))?;
    put(h, UNITS, UNIT, unit(h, &daemon))?;
    if h.pc.exists(ROTATE.0) {
        put(h, ROTATE.0, ROTATE.1, format!("{LOG} {{\n    size 1M\n    rotate 1\n    copytruncate\n    missingok\n    notifempty\n}}\n"))?;
    }
    h.step(&["systemctl", "daemon-reload"])?;
    h.say("ClamAV reads its list of known viruses now. That can take a minute.");
    let slow = How { join: true, limit: 420.0, ..How::default() };
    if again {
        h.step(&["systemctl", "enable", daemon.unit])?;
    }
    let words: &[&str] = if again { &["systemctl", "restart"] } else { &["systemctl", "enable", "--now"] };
    let said = h.ask_how(&[words, &[daemon.unit]].concat(), slow);
    h.shown(&said);
    // some only start it once two lists are there, and then say nothing
    if !said.worked() || !h.systemd_says("is-active", daemon.unit) {
        h.show(&["systemctl", "status", "--no-pager", "-n", "0", daemon.unit]);
        h.show(&["journalctl", "-u", daemon.unit, "-b", "-q", "--no-pager", "--no-hostname", "-n", "10"]);
        return h.end(ended::FAILED, "The service of ClamAV didn't start, so nothing is looked at. What stands above says why.");
    }
    h.step(&["systemctl", "enable", UNIT])?;
    h.step(&["systemctl", "restart", UNIT])?;
    try_it(h, setup)
}

/// Does it really work, or does something keep the service away from these files?
fn try_it(h: &Helper, setup: &Setup) -> Step {
    let config = format!("--config-file={FOLDER}/{FILE}");
    let mut left = 60;
    // it answers once it has read its list
    while h.have("clamdscan") && !h.ask(&["clamdscan", &config, "--ping", "1"]).worked() {
        if left == 0 || h.ending() {
            return h.end(ended::FAILED, "The service of ClamAV runs, but it doesn't answer, so nothing is looked at.");
        }
        std::thread::sleep(Duration::from_secs(if h.pc.made_up() { 0 } else { 2 }));
        left -= 1;
    }
    if !h.systemd_says("is-active", UNIT) {
        h.show(&["journalctl", "-u", UNIT, "-b", "-q", "--no-pager", "--no-hostname", "-n", "10"]);
        return h.end(ended::FAILED, "The protection didn't start. What stands above says why.");
    }
    let mut closed = vec![];
    for folder in setup.folders.iter().filter(|_| h.have("clamdscan")) {
        let is_file = |path: &std::path::PathBuf| {
            path.symlink_metadata().is_ok_and(|m| m.is_file() && (1..1 << 20).contains(&m.len())) && path.to_str().is_some()
        };
        let Some(file) = h.pc.list(folder).into_iter().find(is_file) else { continue };
        let said = h.ask(&["clamdscan", &config, "--fdpass", "--no-summary", "--stdout", file.to_str().unwrap_or_default()]);
        if ![0, 1].contains(&said.code) {
            closed.push(folder.as_str());
            h.shown(&said);
        }
    }
    if !closed.is_empty() {
        let text = format!(
            "The protection runs, but the service of ClamAV may not read files in {}. AppArmor often only lets it into home folders.",
            closed.join(", ")
        );
        return h.end(ended::PARTLY, text);
    }
    h.say(if setup.blocks {
        "ClamAV looks at files in these folders as they are opened, and keeps those with a virus closed."
    } else {
        "ClamAV looks at files in these folders as they are opened, and reports those with a virus."
    });
    Ok(())
}

/// The settings without the line that was added at their end. The same words in a comment are somebody else's.
fn without_socket(text: &str) -> String {
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    if let Some(at) = lines.iter().rposition(|line| line.trim_end() == SOCKET) {
        lines.remove(at);
    }
    lines.concat()
}

fn off(h: &mut Helper) -> Step {
    if h.pc.exists(format!("{UNITS}/{UNIT}")) {
        h.step(&["systemctl", "disable", "--now", UNIT])?;
    }
    for (folder, name) in [(UNITS, UNIT), (FOLDER, FILE), ROTATE] {
        if let Ok(own) = Own::open(&h.pc, folder)
            && own.has(name)
        {
            own.remove(name).or_else(|e| h.end(ended::FAILED, format!("{folder}/{name}: {}", reason(&e))))?;
            h.say(format!("Deleted: {folder}/{name}"));
        }
    }
    h.step(&["systemctl", "daemon-reload"])?;
    let mut all = true;
    for line in note(h) {
        all &= match line.split_once(' ') {
            // Debian's has a socket next to it, which would start it again
            Some(("service", unit)) if SERVICES.contains(&unit) => {
                let socket = unit.replace(".service", ".socket");
                let has = ["/usr/lib/systemd/system", "/lib/systemd/system"].iter().any(|folder| h.pc.exists(format!("{folder}/{socket}")));
                (!has || h.run(&["systemctl", "disable", "--now", &socket])) && h.run(&["systemctl", "disable", "--now", unit])
            }
            Some(("switch", SWITCH)) => h.run(&["setsebool", "-P", SWITCH, "off"]),
            Some(("socket", file)) if SETTINGS.contains(&file) => {
                let (folder, name) = file.rsplit_once('/').expect("a path");
                Own::open(&h.pc, folder).and_then(|own| own.replace(name, without_socket(&own.read(name)?))).is_ok()
            }
            _ => true,
        };
    }
    if let Ok(room) = Own::open(&h.pc, ROOM)
        && room.has(NOTE)
        && all
    {
        let _ = room.remove(NOTE);
    }
    h.say("ClamAV doesn't look at files as they are opened any more. What it found stays in the log.");
    if all { Ok(()) } else { h.end(ended::PARTLY, "Something that was changed for it couldn't be put back. What stands above says what.") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn bench(settings: &str) -> Bench {
        let b = Bench::new();
        b.pc.put("/run/systemd/system/x", "");
        b.pc.put(settings, "User clamscan\nLogSyslog yes\n");
        let unit = if settings.contains("clamd.d") { "clamd@.service" } else { "clamav-daemon.service" };
        b.pc.put(&format!("/usr/lib/systemd/system/{unit}"), "");
        b.pc.put("/var/lib/clamav/bytecode.cvd", "");
        b.pc.put("/var/lib/clamav/daily.cld", "");
        b.pc.put("/home/alex/Down loads/a", "x");
        b.pc.put("/etc/logrotate.d/x", "");
        b.pc.put("/var/log/x", "");
        b.pc.put("/etc/systemd/system/x", "");
        b.program(PROGRAM, "");
        b.program("clamdscan", "exit 0");
        b
    }

    fn line(how: &str, folders: &[&str]) -> String {
        let words: Vec<String> = folders.iter().map(|path| if *path == "not" { path.to_string() } else { base64::encode(path.as_bytes()) }).collect();
        format!("realtime on {how} {}", words.join(" "))
    }

    #[test]
    fn a_service_that_does_not_run() {
        let b = bench("/etc/clamav/clamd.conf");
        b.program("systemctl", "case \"$*\" in is-active*clamav-daemon*) exit 3;; esac; echo \"RAN systemctl $*\"");
        b.tells(&["journalctl"]);
        assert_eq!(b.helper().act(&line("tell", &["/home/alex/Down loads"])), Err(ended::FAILED));
        let said = b.said();
        assert!(said.contains("so nothing is looked at") && said.contains("RAN systemctl disable --now tux-crew-realtime.service"), "{said}");
        assert!(!b.pc.exists(format!("{UNITS}/{UNIT}")) && !b.pc.exists("/etc/tux-crew/realtime.conf"));
    }

    #[test]
    fn who_may_read_what_it_finds() {
        let group = |name: &str, mem: &[&str]| Group {
            name: name.into(),
            passwd: Default::default(),
            gid: Gid::from_raw(1000),
            mem: mem.iter().map(|m| m.to_string()).collect(),
        };
        assert!(is_alone("alex", Some(&group("alex", &[]))) && is_alone("alex", Some(&group("alex", &["alex"]))));
        assert!(!is_alone("alex", Some(&group("users", &[]))) && !is_alone("alex", Some(&group("alex", &["kim"]))) && !is_alone("alex", None));
    }

    #[test]
    fn never_touch() {
        let b = bench("/etc/clamd.d/scan.conf");
        b.program("systemctl", "echo \"RAN systemctl $*\"");
        let mut h = b.helper();
        h.never = Never::read(&words(&["f/etc/systemd/system"]));
        assert_eq!(h.act(&line("tell", &["/home/alex/Down loads"])), Err(ended::KEPT));
        assert_eq!(b.pc.read("/etc/clamd.d/scan.conf").unwrap(), "User clamscan\nLogSyslog yes\n");
        assert!(!b.pc.exists(LOG) && !b.said().contains("RAN systemctl enable"));
    }

    #[test]
    fn on_and_off_again() {
        let b = bench("/etc/clamd.d/scan.conf");
        std::fs::write(b.pc.path("/home/alex/Down loads").join(std::ffi::OsStr::from_bytes(b"\xe4")), "x").unwrap();
        std::fs::set_permissions(b.pc.path("/etc/logrotate.d"), std::fs::Permissions::from_mode(0o750)).unwrap();
        b.program("systemctl", "case \"$*\" in 'is-enabled --quiet clamd@scan.service') exit 1;; esac; echo \"RAN systemctl $*\"");
        b.program("getsebool", "echo 'antivirus_can_scan_system --> off'");
        b.tells(&["setsebool"]);
        let mut h = b.helper();
        assert_eq!(h.act(&line("block", &["/home/alex/Down loads", "not", "/var/lib/clamav"])), Ok(()), "{}", b.said());
        let ours = b.pc.read("/etc/tux-crew/realtime.conf").unwrap();
        let has = [
            "LocalSocket /run/clamd.scan/clamd.sock",
            "OnAccessPrevention yes",
            "OnAccessExcludeUname clamscan",
            "OnAccessIncludePath \"/home/alex/Down loads\"",
            "OnAccessExcludePath /var/lib/clamav",
        ];
        assert!(has.iter().all(|line| ours.lines().any(|one| one == *line)), "{ours}");
        let unit = b.pc.read(format!("{UNITS}/{UNIT}")).unwrap();
        assert!(
            unit.contains("Wants=clamd@scan.service\n")
                && unit.contains("--config-file=/etc/tux-crew/realtime.conf --log=/var/log/tux-crew/realtime.log\n")
        );
        assert!(b.pc.read("/etc/clamd.d/scan.conf").unwrap().ends_with("LogSyslog yes\nLocalSocket /run/clamd.scan/clamd.sock\n"));
        assert!(b.pc.exists(LOG) && b.pc.exists("/etc/logrotate.d/tux-crew-realtime"));
        assert_eq!(std::fs::metadata(b.pc.path("/etc/logrotate.d")).unwrap().mode() & 0o777, 0o750);
        // it is set up again, and what goes back later is still known
        assert_eq!(h.act(&line("tell", &["/home/alex/Down loads"])), Ok(()));
        assert_eq!(h.act("realtime off"), Ok(()));
        assert_eq!(b.pc.read("/etc/clamd.d/scan.conf").unwrap(), "User clamscan\nLogSyslog yes\n");
        assert!(
            ![format!("{UNITS}/{UNIT}"), format!("{FOLDER}/{FILE}"), format!("{ROOM}/{NOTE}"), "/etc/logrotate.d/tux-crew-realtime".into()]
                .iter()
                .any(|path| b.pc.exists(path))
        );
        assert!(b.pc.exists(LOG));
        let calls = b.said();
        assert!(
            calls.contains("setsebool -P antivirus_can_scan_system off") && calls.contains("systemctl disable --now clamd@scan.service"),
            "{calls}"
        );
    }

    /// Fedora has the line as an example, with a "#" in front of it.
    #[test]
    fn a_service_that_runs_without_a_socket() {
        let b = bench("/etc/clamd.d/scan.conf");
        let text = "User clamscan\n#LocalSocket /run/clamd.scan/clamd.sock\nTCPSocket 3310\n\n\n";
        b.pc.put("/etc/clamd.d/scan.conf", text);
        b.program("systemctl", "echo \"RAN systemctl $*\"");
        let mut h = b.helper();
        assert_eq!(h.act(&line("tell", &["/home/alex/Down loads"])), Ok(()), "{}", b.said());
        assert!(b.said().contains("RAN systemctl enable clamd@scan.service\nRAN systemctl restart clamd@scan.service\n"));
        assert_eq!(b.pc.read("/etc/clamd.d/scan.conf").unwrap(), format!("{text}{SOCKET}\n"));
        assert_eq!(h.act("realtime off"), Ok(()));
        assert_eq!(b.pc.read("/etc/clamd.d/scan.conf").unwrap(), text);
        assert_eq!(without_socket("a"), "a");
    }

    #[test]
    fn what_was_on_before_stays_on() {
        let b = bench("/etc/clamav/clamd.conf");
        b.pc.put("/etc/clamav/clamd.conf", "LocalSocket /var/run/clamav/clamd.ctl\nUser clamav\n");
        b.program("systemctl", "exit 0");
        let mut h = b.helper();
        assert_eq!(h.act(&line("tell", &["/home/alex/Down loads"])), Ok(()), "{}", b.said());
        let ours = b.pc.read("/etc/tux-crew/realtime.conf").unwrap();
        assert!(ours.contains("\nLocalSocket /var/run/clamav/clamd.ctl\nOnAccessPrevention no\n"), "{ours}");
        assert_eq!(h.act("realtime off"), Ok(()));
        assert!(!b.said().contains("disable --now clamav-daemon"));
    }

    #[test]
    fn what_does_not_work() {
        let b = bench("/etc/clamav/clamd.conf");
        let mut h = b.helper();
        for (words, code) in [
            (line("tell", &["/"]), WRONG),
            (line("tell", &["/home/."]), WRONG),
            (line("tell", &["/home/alex/none"]), ended::MISSING),
            ("realtime on tell".into(), ended::MISSING),
            ("realtime on tell !".into(), WRONG),
            ("realtime on x".into(), ended::MISSING),
        ] {
            assert_eq!(h.act(&words), Err(code), "{words}");
        }
        b.link("/home/alex/link", b.pc.path("/home/alex/Down loads"));
        assert_eq!(h.act(&line("tell", &["/home/alex/link"])), Err(ended::MISSING));
        // the service may not read the files
        b.program("systemctl", "exit 0");
        b.program("clamdscan", "case \"$*\" in *--ping*) exit 0;; esac; echo 'Permission denied. ERROR'; exit 2");
        assert_eq!(h.act(&line("tell", &["/home/alex/Down loads"])), Err(ended::PARTLY));
        // no list of viruses yet
        std::fs::remove_file(b.pc.path("/var/lib/clamav/daily.cld")).unwrap();
        assert_eq!(h.act(&line("tell", &["/home/alex/Down loads"])), Err(ended::MISSING));
    }
}
