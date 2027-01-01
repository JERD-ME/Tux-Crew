// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! SELinux and AppArmor: what they blocked, and the few things that may be changed about them. Nothing here turns one of them off.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crew_base::confine::{self as known, CONFIG, ENFORCE, MAY_SWITCH, NAMESPACES, OURS, RULES, SWITCHES};
use crew_base::{base64, ended, files};
use sha2::{Digest, Sha256};

use crate::helper::{Helper, Step, WRONG};
use crate::look::{harmless, harmless_lines, last_lines};
use crate::own::Own;
use crate::pattern::is_name;

const PROFILES: &str = "/sys/kernel/security/apparmor/profiles";
/// A link in here to a file with rules: those only log.
const LOOSE: &str = "force-complain";
/// At the next start of the PC, all files get their labels again.
const RELABEL: &str = "/.autorelabel";

// ---------- looking ----------

/// look-confine: what was blocked, which rules only log, and which exceptions there are.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    h.say("@@ log");
    if h.have("journalctl") {
        let said = h.ask(&known::journal());
        h.out.bytes(&harmless_lines(&said.out));
        // it ends with 1 when there is nothing
        if said.code != 0 && !(said.code == 1 && said.out.is_empty() && said.errors.trim_ascii().is_empty()) {
            h.say(known::SILENT);
        }
        if known::is_cut(said.lines().len()) {
            h.say("@@ cut");
            h.say("@@ log");
        }
    }
    for file in ["/var/log/audit/audit.log", "/var/log/kern.log", "/var/log/messages"] {
        let Some(text) = last_lines(&h.pc, file, 50_000) else { continue };
        let text = String::from_utf8_lossy(&text).lines().filter(|line| known::tells(line)).map(|line| format!("{line}\n")).collect::<String>();
        h.out.bytes(&harmless_lines(text.as_bytes()));
    }
    h.say("@@ profiles");
    let files = rule_files(h);
    for row in h.pc.read(PROFILES).unwrap_or_default().lines() {
        // "/usr/bin/man (enforce)", and a name can have spaces in it
        let Some((name, mode)) = row.strip_suffix(')').and_then(|row| row.rsplit_once(" (")) else { continue };
        let file = files.iter().find(|(_, names)| has_name(names, name)).map_or("", |(file, _)| file);
        let ours = if file.starts_with(OURS) {
            "ours"
        } else if is_loose(h, file) {
            "loose"
        } else {
            ""
        };
        h.say(harmless(format!("{mode}\t{file}\t{ours}\t{name}").as_bytes()));
    }
    if h.pc.exists(ENFORCE) && h.have("semanage") {
        h.say("@@ loose");
        // the list has those in it, too, that the distribution only lets log. This tells what was added here: "permissive -a cupsd_t"
        let kinds = h.ask(&["semanage", "permissive", "-E"]);
        for line in kinds.lines() {
            line.strip_prefix("permissive -a ").into_iter().for_each(|kind| h.say(harmless(kind.trim().as_bytes())));
        }
        h.say("@@ switches");
        let switches = h.ask(&["semanage", "boolean", "-l", "-C", "-n"]);
        switches.lines().iter().for_each(|line| h.say(harmless(line.as_bytes())));
        if !kinds.worked() || !switches.worked() {
            h.say("@@ unread");
        }
    }
    Ok(())
}

fn is_loose(h: &Helper, file: &str) -> bool {
    !file.is_empty() && h.pc.path(RULES).join(LOOSE).join(file).symlink_metadata().is_ok()
}

/// The names in a file with rules: of "profile name /path/* flags=(x) {" the first word behind "profile", and of "/path/* {" the path.
fn names_in(text: &str) -> Vec<String> {
    let name = |line: &str| {
        let line = line.trim();
        let head = line.strip_suffix('{')?.trim_end();
        let (head, named) = head.strip_prefix("profile ").map_or((head, false), |rest| (rest.trim_start(), true));
        let first = match head.strip_prefix('"') {
            Some(rest) => rest.split('"').next()?,
            None => head.split_whitespace().next()?,
        };
        (named || first.starts_with(['/', '@'])).then(|| first.to_string())
    };
    text.lines().filter_map(name).collect()
}

/// Are these the rules of that name? The kernel calls one that stands within another, or comes from elsewhere, "outer//inner".
fn has_name(names: &[String], name: &str) -> bool {
    let outer = name.split_once("//").map_or(name, |(outer, _)| outer);
    names.iter().any(|n| n == name || n == outer)
}

/// The files with rules, and which programs those are for.
fn rule_files(h: &Helper) -> Vec<(String, Vec<String>)> {
    let Ok(own) = Own::open(&h.pc, RULES) else { return vec![] };
    let is_rules =
        |name: &String| !name.starts_with('.') && ![".dpkg-", ".rpm", "~", ".pac"].iter().any(|end| name.contains(end)) && own.is_file(name);
    own.names().into_iter().filter(is_rules).filter_map(|name| own.read(&name).ok().map(|text| (name, names_in(&text)))).collect()
}

// ---------- changing ----------

const NOT_THAT: &str = "Refused: that can't be changed here.";

fn done<T>(h: &Helper, result: io::Result<T>) -> Result<T, i32> {
    result.or_else(|e| h.end(ended::FAILED, crew_base::text::reason(&e)))
}

/// confine on|keep-on|label <path>|label-all|allow <switch> <on|off>|loose <name> <on|off>|program <path> <on|off>. Paths and the names of rules are in
/// base64.
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    let selinux = h.pc.exists(ENFORCE);
    match *words {
        ["on"] if selinux => {
            h.step(&["setenforce", "1"])?;
            h.say("SELinux blocks again.");
            Ok(())
        }
        ["keep-on"] if selinux => keep_on(h),
        ["label", path] if selinux => label(h, &path_of(h, path)?),
        ["label-all"] if selinux => {
            done(h, Own::open(&h.pc, "/").and_then(|top| top.put(&RELABEL[1..], 0o644, "")))?;
            h.say("All files get their labels again when the PC starts the next time.");
            Ok(())
        }
        ["allow", name, how @ ("on" | "off")] if selinux => allow(h, name, how == "on"),
        ["loose", name, how @ ("on" | "off")] => {
            let Some(name) = base64::decode(name).and_then(|bytes| String::from_utf8(bytes).ok()) else { return h.end(WRONG, NOT_THAT) };
            if selinux { loose_domain(h, &name, how == "on") } else { loose_rules(h, &name, how == "on") }
        }
        ["program", path, how @ ("on" | "off")] if !selinux => program(h, &path_of(h, path)?, how == "on"),
        _ => h.end(WRONG, NOT_THAT),
    }
}

fn path_of(h: &Helper, coded: &str) -> Result<PathBuf, i32> {
    let sound = |p: &Vec<u8>| p.starts_with(b"/") && !p.iter().any(u8::is_ascii_control) && !p.split(|b| *b == b'/').any(|part| part == b"..");
    match base64::decode(coded).filter(sound) {
        Some(path) => Ok(OsString::from_vec(path).into()),
        None => h.end(WRONG, "Refused: that isn't a path."),
    }
}

/// So that it also blocks after the next start.
fn keep_on(h: &Helper) -> Step {
    if h.pc.word(ENFORCE) != "1" {
        return h.end(ended::FAILED, "Turn it on first, and see whether everything still works.");
    }
    let (folder, name) = CONFIG.rsplit_once('/').unwrap_or_default();
    let own = done(h, Own::open(&h.pc, folder))?;
    let text = done(h, own.read(name))?;
    let is_line = |line: &str| line.trim_start().starts_with("SELINUX=");
    if !text.lines().any(is_line) {
        return h.end(ended::FAILED, format!("There is no line \"SELINUX=\" in {CONFIG}."));
    }
    let new: String = text.split_inclusive('\n').map(|line| if is_line(line) { "SELINUX=enforcing\n" } else { line }).collect();
    h.spare(&[Path::new(CONFIG)])?;
    done(h, own.put(name, 0o644, new))?;
    // the start menu has the last word
    let line = h.pc.read("/proc/cmdline").unwrap_or_default();
    if let Some(word) = line.split_whitespace().find(|word| ["enforcing=0", "selinux=0"].contains(word)) {
        let text = format!(
            "{CONFIG} says so now, but the start options of this PC have \"{word}\" in them, which counts more. Take that out of the start menu."
        );
        return h.end(ended::FAILED, text);
    }
    h.say("SELinux also blocks after the next start.");
    Ok(())
}

/// The label that the rules want for a file. A folder with all that is in it, but not through links.
fn label(h: &Helper, path: &Path) -> Step {
    if !h.have("restorecon") {
        return h.unsupported();
    }
    let Ok(about) = h.pc.path(path).symlink_metadata() else { return h.end(ended::FAILED, "It isn't there any more.") };
    let name = path.as_os_str();
    let whole = ["/", "/usr", "/etc", "/var", "/home"].iter().any(|top| Path::new(top) == path);
    if whole {
        return h.end(WRONG, "Refused: for so much, the labels are set again at the next start.");
    }
    let Some(name) = name.to_str() else { return h.end(WRONG, "Refused: that isn't a path.") };
    // whoever owns a folder on the way could swap something in it for a link meanwhile
    let safe = |folder: &Path| {
        h.pc.path(folder).symlink_metadata().is_ok_and(|m| m.is_dir() && m.uid() == nix::unistd::geteuid().as_raw() && (m.mode() & 0o022 == 0))
    };
    if !path.ancestors().skip(usize::from(!about.is_dir())).all(safe) {
        return h.end(ended::FAILED, "Refused: it is in a folder of another account, which can set the label itself.");
    }
    h.step(&if about.is_dir() { vec!["restorecon", "-R", "-v", name] } else { vec!["restorecon", "-v", name] })?;
    h.say("The labels are as the rules want them.");
    Ok(())
}

fn allow(h: &Helper, name: &str, on: bool) -> Step {
    let Some((name, _)) = MAY_SWITCH.iter().find(|known| known.0 == name) else { return h.end(WRONG, NOT_THAT) };
    if !h.pc.exists(format!("{SWITCHES}/{name}")) || !h.have("setsebool") {
        return h.unsupported();
    }
    h.say("This takes a moment: all rules are built again.");
    h.step(&["setsebool", "-P", name, if on { "on" } else { "off" }])?;
    h.say(format!("{name} is {}.", if on { "on" } else { "off" }));
    Ok(())
}

fn loose_domain(h: &Helper, name: &str, on: bool) -> Step {
    if !is_name(name, "", "_", 80) || !known::may_loosen(name) {
        return h.end(WRONG, "Refused: the rules for this one stay.");
    }
    if !h.have("semanage") {
        return h.unsupported();
    }
    h.step(&["semanage", "permissive", if on { "-a" } else { "-d" }, name])?;
    h.say(if on { "What it isn't allowed to do is only written down from now on." } else { "Its rules count again." });
    Ok(())
}

/// The link that says so is the way of AppArmor itself, so its own tools can undo it too.
fn loose_rules(h: &Helper, name: &str, on: bool) -> Step {
    if !h.have("apparmor_parser") {
        return h.unsupported();
    }
    let files = rule_files(h);
    let Some((file, _)) = files.iter().find(|(file, names)| !file.starts_with(OURS) && has_name(names, name)) else {
        return h.end(WRONG, format!("There is no file with these rules in {RULES}. Another program looks after them."));
    };
    let links = done(h, Own::made(&h.pc, RULES).and_then(|rules| rules.made_folder(LOOSE)))?;
    let place = h.pc.path(RULES).join(LOOSE).join(file);
    if on {
        if !links.has(file) {
            done(h, std::os::unix::fs::symlink(format!("{RULES}/{file}"), &place))?;
        }
    } else if links.has(file) {
        done(h, links.remove(file))?;
    }
    if let Err(code) = h.step(&["apparmor_parser", "-r", &format!("{RULES}/{file}")]) {
        // as it was
        let _ = if on { links.remove(file) } else { std::os::unix::fs::symlink(format!("{RULES}/{file}"), &place) };
        return Err(code);
    }
    h.say(if on { "What it isn't allowed to do is only written down from now on." } else { "Its rules count again." });
    Ok(())
}

/// The file with the rules for a program. Two of the same name in different places don't get in each other's way.
fn file_for(path: &Path) -> String {
    let name: String =
        path.file_name().unwrap_or_default().to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect();
    let mark = Sha256::digest(path.as_os_str().as_encoded_bytes()).iter().take(4).map(|b| format!("{b:02x}")).collect::<String>();
    format!("{OURS}{name}.{mark}")
}

/// Rules for one program that allow it all, as if it had none, and namespaces too.
fn program(h: &Helper, path: &Path, on: bool) -> Step {
    if !h.have("apparmor_parser") || !h.pc.exists(NAMESPACES) {
        return h.unsupported();
    }
    let own = done(h, Own::open(&h.pc, RULES))?;
    if !on {
        let file = file_for(path);
        if !own.is_file(&file) {
            return h.end(ended::FAILED, "There is no exception for this program.");
        }
        h.step(&["apparmor_parser", "-R", &format!("{RULES}/{file}")])?;
        done(h, own.remove(&file))?;
        h.say("The exception is taken back.");
        return Ok(());
    }
    // the kernel looks at where a file really is
    let real = h.pc.shown(&files::real_path(&h.pc.path(path)));
    let about = h.pc.path(&real).symlink_metadata().ok().filter(|m| m.is_file() && m.mode() & 0o111 != 0);
    let name = real.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let Some(text) = real.to_str().filter(|_| about.is_some()) else { return h.end(ended::FAILED, "That isn't a program.") };
    if known::runs_anything(name) {
        return h.end(WRONG, "Refused: this program runs others, so every program would be allowed the same.");
    }
    // these mean something in the rules
    if text.contains(['*', '?', '[', ']', '{', '}', '^', '"', '\\']) || text.contains(char::is_control) {
        return h.end(ended::FAILED, "This name has characters in it that AppArmor takes for something else. Rename the file first.");
    }
    let file = file_for(&real);
    let abi = if h.pc.exists(format!("{RULES}/abi/4.0")) { "abi <abi/4.0>,\n" } else { "" };
    let rules = format!(
        "# Made by Tux Crew: this program may make namespaces. \"Take back\" in the app deletes this file.\n{abi}include <tunables/global>\n\n\
         profile {file} \"{text}\" flags=(unconfined) {{\n  userns,\n}}\n"
    );
    done(h, own.put(&file, 0o644, rules))?;
    if let Err(code) = h.step(&["apparmor_parser", "-r", &format!("{RULES}/{file}")]) {
        let _ = own.remove(&file);
        h.say("AppArmor didn't take the exception, so it is deleted again.");
        return Err(code);
    }
    h.say(format!("{name} may make namespaces now. Start it again."));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    fn code(path: impl AsRef<Path>) -> String {
        base64::encode(path.as_ref().as_os_str().as_encoded_bytes())
    }
    /// A made-up PC has its own folder for everything, and `restorecon` gets the path as it is there.
    fn selinux(b: &Bench) {
        b.pc.put(ENFORCE, "1");
        b.tells(&["setenforce", "restorecon", "setsebool", "semanage"]);
        b.pc.put(CONFIG, "# SELINUX= can be one of three\nSELINUX=permissive\nSELINUXTYPE=targeted\n");
    }
    fn armor(b: &Bench) {
        b.tells(&["apparmor_parser"]);
        b.pc.put(NAMESPACES, "1\n");
        b.pc.put(
            &format!("{RULES}/usr.bin.man"),
            "abi <abi/4.0>,\n# profile old {\nprofile man /usr/bin/man {\n  /usr/** r,\n}\nprofile man_groff {\n}\n",
        );
        b.pc.put(&format!("{RULES}/usr.sbin.x"), "/usr/sbin/{x,y} flags=(complain) {\n  capability sys_admin,\n}\n");
        b.pc.put(&format!("{RULES}/usr.bin.man.dpkg-old"), "profile man_old /x {\n}\n");
        b.pc.put(&format!("{RULES}/abi/4.0"), "");
    }

    #[test]
    fn the_names_in_a_file_with_rules() {
        let text = "profile \"with space\" \"/opt/a b\" flags=(x) {\n/usr/bin/a {\n  ^hat {\n if x {\n@{bin}/b {\n#/no {\nprofile open\n";
        assert_eq!(names_in(text), ["with space", "/usr/bin/a", "@{bin}/b"]);
        // the kernel names those that stand in others, or come from another file, together with the outer ones
        let names = ["libreoffice-soffice".to_string(), "/usr/sbin/cupsd".into()];
        assert!(has_name(&names, "libreoffice-soffice") && has_name(&names, "libreoffice-soffice//gpg"));
        assert!(has_name(&names, "/usr/sbin/cupsd//third_party") && !has_name(&names, "gpg") && !has_name(&names, "other//libreoffice-soffice"));
    }

    #[test]
    fn what_there_is_to_see() {
        let b = Bench::new();
        let mut h = b.helper();
        armor(&b);
        b.tells(&["journalctl"]);
        b.pc.put("/var/log/kern.log", "x\nkernel: apparmor=\"DENIED\" operation=\"open\"\n");
        b.pc.put(PROFILES, "man (enforce)\n/usr/sbin/{x,y} (complain)\nsnap.a.b (enforce)\nodd\n");
        b.link(&format!("{RULES}/{LOOSE}/usr.bin.man"), "/x");
        assert_eq!(h.act("look-confine"), Ok(()));
        let said = b.said();
        assert!(said.starts_with("@@ log\nRAN journalctl --since=-7d -r "), "{said}");
        let rest = "kernel: apparmor=\"DENIED\" operation=\"open\"\n@@ profiles\nenforce\tusr.bin.man\tloose\tman\n\
                    complain\tusr.sbin.x\t\t/usr/sbin/{x,y}\nenforce\t\t\tsnap.a.b\n";
        assert!(said.ends_with(rest), "{said}");
        selinux(&b);
        assert_eq!(h.act("look-confine"), Ok(()));
        let said = b.said();
        assert!(said.contains("@@ loose\n@@ switches\nRAN semanage boolean -l -C -n\n"), "{said}");
        b.program(
            "semanage",
            "case \"$*\" in 'permissive -E') echo 'permissive -a cupsd_t' ;; permissive*) echo 'unrecognized arguments' >&2; exit 2 ;; esac",
        );
        assert_eq!(h.act("look-confine"), Ok(()));
        let said = b.said();
        assert!(said.ends_with("@@ loose\ncupsd_t\n@@ switches\n"), "{said}");
    }

    #[test]
    fn a_log_that_does_not_answer() {
        let b = Bench::new();
        for (program, silent) in [
            ("exit 1", false),
            ("echo 'x denied'", false),
            ("echo 'unrecognized option' >&2; exit 1", true),
            ("echo 'x denied'; /bin/sleep 20", true),
        ] {
            b.program("journalctl", program);
            let mut h = b.helper();
            h.limit = 0.5;
            assert_eq!(h.act("look-confine"), Ok(()));
            assert_eq!(b.said().contains(known::SILENT), silent, "{program}");
        }
    }

    #[test]
    fn selinux_on_again() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("confine on"), Err(WRONG)); // there is none here
        selinux(&b);
        b.said();
        assert_eq!((h.act("confine on"), b.said()), (Ok(()), "RAN setenforce 1\nSELinux blocks again.\n".into()));
        b.pc.put(ENFORCE, "0");
        assert_eq!(h.act("confine keep-on"), Err(ended::FAILED)); // not before it was tried
        b.pc.put(ENFORCE, "1");
        assert_eq!(h.act("confine keep-on"), Ok(()));
        assert_eq!(b.pc.read(CONFIG).unwrap(), "# SELINUX= can be one of three\nSELINUX=enforcing\nSELINUXTYPE=targeted\n");
        b.pc.put("/proc/cmdline", "root=UUID=1 ro enforcing=0 quiet\n");
        b.said();
        assert_eq!(h.act("confine keep-on"), Err(ended::FAILED));
        assert!(b.said().contains("have \"enforcing=0\" in them"));
        assert_eq!(h.act("confine label-all"), Ok(()));
        assert!(b.pc.exists(RELABEL));
        for words in ["off", "0", "on x", "", "disable"] {
            assert_eq!(h.act(&format!("confine {words}")), Err(WRONG), "{words}");
        }
    }

    #[test]
    fn labels() {
        let b = Bench::new();
        let mut h = b.helper();
        selinux(&b);
        b.pc.put("/srv/web/a b", "");
        assert_eq!(h.act(&format!("confine label {}", code("/srv/web/a b"))), Ok(()));
        assert!(b.said().starts_with("RAN restorecon -v /srv/web/a b\n"));
        assert_eq!(h.act(&format!("confine label {}", code("/srv/web"))), Ok(()));
        assert!(b.said().starts_with("RAN restorecon -R -v /srv/web\n"));
        let wrong = [code("/"), code("/etc"), code("srv"), code("/srv/../etc"), code("/srv/web\n"), "-R".into(), "/srv".into()];
        for words in wrong {
            assert_eq!(h.act(&format!("confine label {words}")), Err(WRONG), "{words}");
        }
        assert_eq!(h.act(&format!("confine label {}", code("/srv/no"))), Err(ended::FAILED));
        // a way that somebody else can change, or that goes through a link
        b.link("/srv/link", b.pc.path("/srv/web"));
        assert_eq!(h.act(&format!("confine label {}", code("/srv/link/a b"))), Err(ended::FAILED));
        std::fs::set_permissions(b.pc.path("/srv/web"), std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
        assert_eq!(h.act(&format!("confine label {}", code("/srv/web/a b"))), Err(ended::FAILED));
        assert!(!b.said().contains("RAN"));
    }

    #[test]
    fn switches() {
        let b = Bench::new();
        let mut h = b.helper();
        selinux(&b);
        assert_eq!(h.act("confine allow selinuxuser_execheap on"), Err(ended::MISSING)); // these rules don't have it
        b.pc.put(&format!("{SWITCHES}/selinuxuser_execheap"), "0 0");
        b.pc.put(&format!("{SWITCHES}/secure_mode_insmod"), "0 0");
        b.said();
        assert_eq!(h.act("confine allow selinuxuser_execheap on"), Ok(()));
        assert!(b.said().contains("RAN setsebool -P selinuxuser_execheap on\n"));
        assert_eq!(h.act("confine allow selinuxuser_execheap off"), Ok(()));
        assert!(b.said().contains("RAN setsebool -P selinuxuser_execheap off\n"));
        for words in ["secure_mode_insmod on", "../enforce on", "selinuxuser_execheap 1", "selinuxuser_execheap", "-P on"] {
            assert_eq!(h.act(&format!("confine allow {words}")), Err(WRONG), "{words}");
        }
    }

    #[test]
    fn rules_that_only_log() {
        let b = Bench::new();
        let mut h = b.helper();
        selinux(&b);
        assert_eq!(h.act(&format!("confine loose {} on", code("cupsd_t"))), Ok(()));
        assert!(b.said().starts_with("RAN semanage permissive -a cupsd_t\n"));
        assert_eq!(h.act(&format!("confine loose {} off", code("cupsd_t"))), Ok(()));
        assert!(b.said().starts_with("RAN semanage permissive -d cupsd_t\n"));
        for name in ["sshd_t", "init_t", "unconfined_t", "-l", "cupsd_t x", "cupsd", ""] {
            assert_eq!(h.act(&format!("confine loose {} on", code(name))), Err(WRONG), "{name}");
        }
        assert_eq!(h.act("confine loose cupsd_t on"), Err(WRONG)); // not in base64

        std::fs::remove_file(b.pc.path(ENFORCE)).unwrap();
        armor(&b);
        b.said();
        let link = format!("{RULES}/{LOOSE}/usr.bin.man");
        assert_eq!(h.act(&format!("confine loose {} on", code("man_groff"))), Ok(()));
        assert!(b.said().starts_with("RAN apparmor_parser -r /etc/apparmor.d/usr.bin.man\n"));
        assert_eq!(std::fs::read_link(b.pc.path(&link)).unwrap(), Path::new("/etc/apparmor.d/usr.bin.man"));
        assert_eq!(h.act(&format!("confine loose {} off", code("man//inside"))), Ok(()));
        assert!(b.pc.path(&link).symlink_metadata().is_err());
        for name in ["old", "man_old", "snap.a.b", "../x", ""] {
            assert_eq!(h.act(&format!("confine loose {} on", code(name))), Err(WRONG), "{name}");
        }
        b.program("apparmor_parser", "echo bad; exit 1");
        assert!(h.act(&format!("confine loose {} on", code("man"))).is_err());
        assert!(b.pc.path(&link).symlink_metadata().is_err()); // as it was
    }

    #[test]
    fn an_exception_for_one_program() {
        let b = Bench::new();
        let mut h = b.helper();
        armor(&b);
        let program = |path: &str| {
            let file = b.pc.put(path, "x");
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        };
        program("/home/alex/My Apps/Notes (1).AppImage");
        let path = "/home/alex/My Apps/Notes (1).AppImage";
        assert_eq!(h.act(&format!("confine program {} on", code(path))), Ok(()));
        let said = b.said();
        let file = file_for(Path::new(path));
        assert!(
            file.starts_with("tux-crew.Notes1AppImage.") && said.starts_with(&format!("RAN apparmor_parser -r /etc/apparmor.d/{file}\n")),
            "{said}"
        );
        let rules = b.pc.read(format!("{RULES}/{file}")).unwrap();
        assert!(
            rules
                .ends_with(&format!("abi <abi/4.0>,\ninclude <tunables/global>\n\nprofile {file} \"{path}\" flags=(unconfined) {{\n  userns,\n}}\n")),
            "{rules}"
        );
        assert_eq!(names_in(&rules), [&file[..]]);
        assert_eq!(h.act(&format!("confine loose {} on", code(&file))), Err(WRONG)); // that has its own button
        assert_eq!(h.act(&format!("confine program {} off", code(path))), Ok(()));
        assert!(!b.pc.exists(format!("{RULES}/{file}")));
        assert_eq!(h.act(&format!("confine program {} off", code(path))), Err(ended::FAILED));
        b.said();

        program("/usr/bin/bash");
        program("/opt/python3.14");
        program("/opt/a*");
        program("/opt/a\" flags=(x) {");
        b.pc.put("/opt/text", "x");
        b.link("/opt/link", b.pc.path("/usr/bin/bash"));
        for (path, code_) in [
            ("/usr/bin/bash", WRONG),
            ("/opt/python3.14", WRONG),
            ("/opt/link", WRONG),
            ("/opt/a*", ended::FAILED),
            ("/opt/a\" flags=(x) {", ended::FAILED),
            ("/opt/text", ended::FAILED),
            ("/opt", ended::FAILED),
            ("/opt/no", ended::FAILED),
            ("/opt/a\nuserns", WRONG),
        ] {
            assert_eq!(h.act(&format!("confine program {} on", code(path))), Err(code_), "{path}");
        }
        assert!(!b.said().contains("RAN"));
        b.program("apparmor_parser", "exit 1");
        assert!(h.act(&format!("confine program {} on", code(path))).is_err());
        assert!(!b.pc.exists(format!("{RULES}/{file}")));
    }
}
