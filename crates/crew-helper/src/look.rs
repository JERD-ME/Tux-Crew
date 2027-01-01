// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the pages of the system's own tools show, as far as only root can see it. What begins with "look-" only reads.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crew_base::confine::SILENT;
use crew_base::pc::{Pc, in_folder};
use crew_base::{ended, files};

use crate::helper::{Helper, Step, WRONG};
use crate::own::reach;

/// Of one file with rules or keys.
const MOST_BYTES: u64 = 200_000;

/// The last lines of a log. None: it isn't there, or is a link.
pub fn last_lines(pc: &Pc, path: &str, most: usize) -> Option<Vec<u8>> {
    const LONGEST: u64 = 32 << 20;
    let mut file = File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(pc.path(path)).ok()?;
    let about = file.metadata().ok().filter(std::fs::Metadata::is_file)?;
    file.seek(SeekFrom::Start(about.len().saturating_sub(LONGEST))).ok()?;
    let mut all = vec![];
    file.take(LONGEST).read_to_end(&mut all).ok()?;
    let end = all.len() - usize::from(all.ends_with(b"\n"));
    let begin = all[..end].iter().enumerate().rev().filter(|(_, b)| **b == b'\n').nth(most.saturating_sub(1)).map_or(0, |(at, _)| at + 1);
    Some(all.split_off(begin))
}

/// look-logs <0 or -1 to -99> <0-7> <all|kernel|services|mine>: the messages of one start of the PC, as serious as that or more.
pub fn logs(h: &mut Helper, words: &[&str]) -> Step {
    let part = |at: usize, usual| words.get(at).copied().unwrap_or(usual);
    let (start, level, from) = (part(0, "0"), part(1, "3"), part(2, "all"));
    let back = start.strip_prefix('-').map(str::as_bytes);
    let is_start = start == "0" || matches!(back, Some([b'1'..=b'9'] | [b'1'..=b'9', b'0'..=b'9']));
    let is_level = matches!(level.as_bytes(), [b'0'..=b'7']);
    if !is_start || !is_level || !["all", "kernel", "services", "mine"].contains(&from) || words.len() > 3 {
        return h.end(WRONG, "Refused: that isn't a part of the log.");
    }
    if !h.have("journalctl") {
        let Some(text) = ["/var/log/syslog", "/var/log/messages"].iter().find_map(|file| last_lines(&h.pc, file, 5000)) else {
            return h.unsupported();
        };
        h.out.bytes(&text);
        return Ok(());
    }
    let mine;
    let mut cmd = vec!["journalctl", "-b", start, "-p", level];
    match from {
        "kernel" => cmd.push("-k"),
        "mine" => {
            mine = format!("_UID={}", h.known_user()?);
            cmd.push(&mine);
        }
        _ => {}
    }
    cmd.extend(["-r", "-n", "5000", "-o", "json", "--all", "-q", "--no-pager"]);
    cmd.push("--output-fields=MESSAGE,PRIORITY,SYSLOG_IDENTIFIER,_COMM,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_PID,_UID,_TRANSPORT");
    if h.show(&cmd) { Ok(()) } else { Err(ended::FAILED) }
}

/// The files with the rules of sudo and doas. sudo itself passes over names with a point in them, or with a ~ at the end.
pub fn rules(pc: &Pc) -> Vec<PathBuf> {
    rules_in(&pc.path("/")).into_iter().map(|file| Path::new("/").join(file)).collect()
}

/// The same for a system in this folder.
pub fn rules_in(top: &Path) -> Vec<PathBuf> {
    let main = ["etc/sudoers", "usr/etc/sudoers"].into_iter().find(|file| top.join(file).exists()); // openSUSE has the second one
    let names = |folder: &str| in_folder(&top.join(folder)).into_iter().filter_map(|file| Some(Path::new(folder).join(file.file_name()?))).collect();
    let more = ["etc/sudoers.d", "usr/etc/sudoers.d"].into_iter().flat_map(|folder| -> Vec<PathBuf> { names(folder) });
    let counts = |file: &PathBuf| !file.file_name().is_some_and(|name| name.to_string_lossy().contains('.') || name.to_string_lossy().ends_with('~'));
    let all = main.map(PathBuf::from).into_iter().chain(more.filter(counts)).chain([PathBuf::from("etc/doas.conf")]);
    all.filter(|file| top.join(file).is_file()).collect()
}

/// The lines with keys of a file in somebody's home. Whoever owns the home can swap anything in there for a link, and must not be able to show us a
/// file of their choice in this way.
fn keys(pc: &Pc, home: &Path, name: &str) -> io::Result<Vec<u8>> {
    let file = File::from(reach(&files::real_path(&pc.path(home)), &Path::new(".ssh").join(name), false)?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut all = vec![];
    file.take(MOST_BYTES * 20).read_to_end(&mut all)?;
    // "@@" begins a part of the answer, and the owner of this file must not be able to make up others
    let is_key = |line: &&[u8]| !line.starts_with(b"@@") && (line.windows(4).any(|w| w == b"ssh-") || line.windows(6).any(|w| w == b"ecdsa-"));
    let mut found: Vec<u8> = all.split(|b| *b == b'\n').filter(is_key).flat_map(|line| [line, b"\n"].concat()).collect();
    found.truncate(MOST_BYTES as usize);
    Ok(found)
}

/// Text of a file, so that no line of it can be taken for one of ours: "@@" begins a part of the answer, and the app also ends a line at \r and leaves
/// colours out.
pub fn harmless(text: &[u8]) -> Vec<u8> {
    let mut safe = Vec::with_capacity(text.len());
    for line in text.split_inclusive(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r\n").map_or_else(|| line.to_vec(), |l| [l, b"\n"].concat());
        if line.starts_with(b"@@") {
            safe.push(b' ');
        }
        safe.extend(line.iter().map(|b| if matches!(b, b'\n' | b'\t') || !b.is_ascii_control() { *b } else { b'?' }));
    }
    safe
}

/// The same for a whole file or a whole answer. It ends with the end of a line, so that what comes next begins one.
pub fn harmless_lines(text: &[u8]) -> Vec<u8> {
    let mut safe = harmless(text);
    if safe.last().is_some_and(|b| *b != b'\n') {
        safe.push(b'\n');
    }
    safe
}

/// look-accounts: the rules of sudo and doas, the SSH keys, which accounts have a password, and who signed in or tried to.
pub fn accounts(h: &mut Helper, _: &[&str]) -> Step {
    let say_part = |name: String, text: Vec<u8>| {
        h.say(name);
        h.out.bytes(&[harmless(&text), b"\n".to_vec()].concat());
    };
    for file in rules(&h.pc) {
        let mut text = vec![];
        if File::open(h.pc.path(&file)).and_then(|f| f.take(MOST_BYTES).read_to_end(&mut text)).is_ok() {
            say_part(format!("@@ rules {}", file.display()), text);
        }
    }
    let accounts = h.accounts();
    if accounts.is_none() {
        h.say("@@ hidden");
    }
    for account in accounts.unwrap_or_default().iter().filter(|a| a.home.is_absolute()) {
        for name in ["authorized_keys", "authorized_keys2"] {
            let place = format!("{} {}/.ssh/{name}", account.name, account.home.display());
            match keys(&h.pc, &account.home, name) {
                Ok(found) => say_part(format!("@@ keys {place}"), found),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                // a link, most likely. sshd follows it, so whoever has one of the keys in there gets in
                Err(_) => h.say(format!("@@ hidden {place}")),
            }
        }
    }
    h.say("@@ states");
    let today = h.pc.now() / 86400.0;
    for row in h.pc.read("/etc/shadow").unwrap_or_default().lines() {
        let Some((name, rest)) = row.split_once(':') else { continue };
        let fields: Vec<&str> = rest.split(':').collect();
        // the day from which nobody gets in any more, with a key neither
        let ended = fields.get(6).and_then(|day| day.parse::<f64>().ok()).is_some_and(|day| (0.0..=today).contains(&day));
        let state = match fields[0] {
            _ if ended => "locked",
            "" => "none",
            hash if crate::accounts::is_bare(hash) => "bare",
            // this only stops the password
            hash if hash.starts_with(['!', '*']) => "closed",
            _ => "set",
        };
        h.say(format!("{name} {state}")); // and never the password itself, also not in this form
    }
    h.say("@@ log");
    if h.have("journalctl") {
        let fields = "--output-fields=MESSAGE,SYSLOG_IDENTIFIER,_COMM";
        let answered = h.show(&[
            "journalctl",
            "SYSLOG_FACILITY=4",
            "SYSLOG_FACILITY=10",
            "--since=-30d",
            "-r",
            "-n",
            "20000",
            "-o",
            "json",
            fields,
            "-q",
            "--no-pager",
        ]);
        if !answered {
            h.say(SILENT);
        }
    } else {
        let logs = ["/var/log/auth.log", "/var/log/secure"].iter().filter_map(|file| last_lines(&h.pc, file, 20000));
        logs.for_each(|text| h.out.bytes(&harmless_lines(&text)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn one_part_of_the_log() {
        let b = Bench::new();
        let mut h = b.helper();
        b.tells(&["journalctl"]);
        let rest = "-r -n 5000 -o json --all -q --no-pager \
                    --output-fields=MESSAGE,PRIORITY,SYSLOG_IDENTIFIER,_COMM,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_PID,_UID,_TRANSPORT";
        for (words, which) in [
            ("", "-b 0 -p 3"),
            (" 0 4 all", "-b 0 -p 4"),
            (" -1 7 kernel", "-b -1 -p 7 -k"),
            (" -99 0 services", "-b -99 -p 0"),
            (" 0 3 mine", "-b 0 -p 3 _UID=1000"),
        ] {
            h.user = Some(1000);
            assert_eq!((h.act(&format!("look-logs{words}")), b.said()), (Ok(()), format!("RAN journalctl {which} {rest}\n")));
        }
        for words in
            [" 1", " -0", " -100", " 00", " +1", " 0 8", " 0 -1", " 0 33", " 0 3 root", " 0 3 all x", " --file=/etc/shadow", " 0 3 -k", " 0 é", "x"]
        {
            assert_eq!(h.act(&format!("look-logs{words}")), Err(WRONG), "{words}");
            assert!(!b.said().contains("RAN"));
        }
        h.user = None;
        assert_eq!(h.act("look-logs 0 3 mine"), Err(ended::FAILED));
    }

    #[test]
    fn a_log_that_is_a_file() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("look-logs"), Err(ended::MISSING));
        b.pc.put("/var/log/messages", (0..6000).map(|n| format!("line {n}\n")).collect::<String>());
        b.said();
        assert_eq!(h.act("look-logs"), Ok(()));
        let said = b.said();
        assert!(said.starts_with("line 1000\n") && said.ends_with("line 5999\n"));
        b.link("/var/log/syslog", b.pc.put("/etc/shadow", "secret\n"));
        assert_eq!(h.act("look-logs"), Ok(()));
        assert!(!b.said().contains("secret"));
        b.pc.put("/var/log/odd", "one\ntwo");
        let last = |path: &str, most| last_lines(&b.pc, path, most).map(|t| String::from_utf8(t).unwrap());
        assert_eq!((last("/var/log/odd", 1), last("/var/log/odd", 9), last("/var/log", 9)), (Some("two".into()), Some("one\ntwo".into()), None));
    }

    #[test]
    fn who_can_get_in() {
        let b = Bench::new();
        let mut h = b.helper();
        b.pc.put("/etc/sudoers", "root ALL=(ALL) ALL");
        b.pc.put("/etc/sudoers.d/mine", "alex ALL=(ALL) ALL\n");
        b.pc.put("/etc/sudoers.d/old~", "no");
        b.pc.put("/etc/sudoers.d/x.rpmsave", "no");
        b.pc.put("/etc/doas.conf", "permit alex\n");
        let keys = "# mine\nssh-ed25519 AAAA alex@pc\n@@ rules /etc/ssh-x\necdsa-sha2-nistp256 BBBB\nno key\n";
        b.pc.put("/home/alex/.ssh/authorized_keys", keys);
        b.pc.put(
            "/etc/shadow",
            "root:!:1::::::\nalex:$6$x$y:1:::::99999999:\nann::1::::::\nmail:*:1::::::\neve:!$6$x$y:1::::::\nbob:!$6$x$y:1:::::1:\n",
        );
        b.pc.put("/var/log/auth.log", "sshd: hello\n");
        assert_eq!(h.act("look-accounts"), Ok(()));
        assert_eq!(
            b.said(),
            "@@ rules /etc/sudoers\nroot ALL=(ALL) ALL\n@@ rules /etc/sudoers.d/mine\nalex ALL=(ALL) ALL\n\n@@ rules /etc/doas.conf\npermit alex\n\n\
             @@ keys alex /home/alex/.ssh/authorized_keys\nssh-ed25519 AAAA alex@pc\necdsa-sha2-nistp256 BBBB\n\n\
             @@ states\nroot bare\nalex set\nann none\nmail bare\neve closed\nbob locked\n@@ log\nsshd: hello\n"
        );
        // nobody can make up a part of the answer, also not with what the app takes for a new line
        b.pc.put("/home/alex/.ssh/authorized_keys", "ssh-x\r@@ states\nssh-x\x1b[2K@@ rules /x\nssh-ed25519 AAAA a\tb\r\n");
        b.pc.put("/var/log/auth.log", "sshd: x\r@@ rules /etc/y\n@@ states\n");
        h.act("look-accounts").unwrap();
        let said = b.said();
        assert!(said.contains("\nssh-x?@@ states\nssh-x?[2K@@ rules /x\nssh-ed25519 AAAA a\tb\n"), "{said}");
        assert!(said.ends_with("@@ log\nsshd: x?@@ rules /etc/y\n @@ states\n"), "{said}");
        b.tells(&["journalctl"]);
        h.act("look-accounts").unwrap();
        assert!(b.said().contains("@@ log\nRAN journalctl SYSLOG_FACILITY=4 SYSLOG_FACILITY=10 --since=-30d -r -n 20000 -o json "));
    }

    #[test]
    fn a_link_in_a_home_is_not_followed() {
        let b = Bench::new();
        let mut h = b.helper();
        let secret = b.pc.put("/root/ssh/authorized_keys", "ssh-secret\n");
        b.link("/home/alex/.ssh/authorized_keys", &secret);
        b.link("/home/alex/.ssh/authorized_keys2", "authorized_keys");
        let hidden = |said: String| {
            let of = |begin: &str| said.lines().filter(|line| line.starts_with(begin)).count();
            assert!(!said.contains("ssh-secret") && of("@@ keys") == 0, "{said}");
            of("@@ hidden alex /home/alex/.ssh/authorized_keys")
        };
        assert_eq!((h.act("look-accounts"), hidden(b.said())), (Ok(()), 2)); // but it says that they are there
        std::fs::remove_dir_all(b.pc.path("/home/alex/.ssh")).unwrap();
        b.link("/home/alex/.ssh", secret.parent().unwrap());
        assert_eq!((h.act("look-accounts"), hidden(b.said())), (Ok(()), 2));
        std::fs::remove_file(b.pc.path("/home/alex/.ssh")).unwrap();
        std::fs::create_dir(b.pc.path("/home/alex/.ssh")).unwrap();
        nix::unistd::mkfifo(&b.pc.path("/home/alex/.ssh/authorized_keys"), nix::sys::stat::Mode::S_IRWXU).unwrap(); // would make it wait for ever
        assert_eq!((h.act("look-accounts"), hidden(b.said())), (Ok(()), 1));
        // the home itself can be reached through a link, such as /home on systems with a fixed image
        std::fs::remove_dir_all(b.pc.path("/home/alex")).unwrap();
        b.link("/home/alex", b.pc.path("/var/home/alex"));
        b.pc.put("/var/home/alex/.ssh/authorized_keys", "ssh-rsa X\n");
        assert_eq!(h.act("look-accounts"), Ok(()));
        assert!(b.said().contains("@@ keys alex /home/alex/.ssh/authorized_keys\nssh-rsa X\n"));
    }
}
