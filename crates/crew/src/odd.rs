// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Many pages read what other programs say, and a new version of such a program can say it differently. Then the page would be empty or wrong
//! without a word. Whoever reads an answer notes here that it made no sense, the page says so, and the help report has the answer.
//!
//! A program that is missing, off, too slow or refuses is something else, and so is a version that the app doesn't know: neither is noted.

use std::collections::BTreeMap;
use std::sync::{LazyLock, MutexGuard};

use regex::{Captures, Regex};
use serde_json::Value;

use crate::pc::{Odd, Pc};
use crate::text::printable;

/// Words of the command that name a question.
const WORDS: usize = 9;
/// Letters of a question, and of a line of an answer.
const LONGEST: usize = 160;
/// Lines of an answer that are kept.
const LINES: usize = 3;

/// The programs that don't have the name under which people know them.
const NAMES: &[(&str, &str)] = &[
    ("systemctl", "systemd"),
    ("journalctl", "systemd"),
    ("timedatectl", "systemd"),
    ("busctl", "systemd"),
    ("firewall-cmd", "firewalld"),
    ("nft", "nftables"),
    ("iptables-save", "iptables"),
    ("ip6tables-save", "iptables"),
    ("clamscan", "ClamAV"),
    ("clamdscan", "ClamAV"),
    ("nmcli", "NetworkManager"),
    ("mmcli", "ModemManager"),
    ("bluetoothctl", "BlueZ"),
    ("chronyc", "chrony"),
    ("flatpak", "Flatpak"),
    ("snap", "Snap"),
    ("docker", "Docker"),
    ("podman", "Podman"),
    ("lpstat", "CUPS"),
    ("tuned-adm", "TuneD"),
    ("powerprofilesctl", "power-profiles-daemon"),
    ("pw-dump", "PipeWire"),
    ("pactl", "PulseAudio"),
    ("lsblk", "util-linux"),
    ("ip", "iproute2"),
    ("ss", "iproute2"),
    ("nmap", "Nmap"),
];

/// What these say has names of networks, devices, files or people in it. Of their answers only the form is kept.
const PRIVATE: [&str; 18] = [
    "nmcli",
    "mmcli",
    "bluetoothctl",
    "journalctl",
    "lpstat",
    "ip",
    "ss",
    "nmap",
    "docker",
    "podman",
    "clamscan",
    "clamdscan",
    "pactl",
    "pw-dump",
    "wpctl",
    "busctl",
    "lsblk",
    "flatpak",
];

/// How a program says that it doesn't know an option, a command or a field any more.
static UNKNOWN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(unrecognized|unrecognised|unknown|invalid|illegal|no such|unexpected|unsupported) (option|command|argument|field|column|variant|verb|property|flag|subcommand|operation)|failed to deserialize",
    )
    .expect("a fixed pattern")
});

fn notes(pc: &Pc) -> MutexGuard<'_, BTreeMap<String, Odd>> {
    pc.odd.lock().unwrap_or_else(|e| e.into_inner())
}

fn question<S: AsRef<str>>(cmd: &[S]) -> String {
    let words: Vec<&str> = cmd.iter().take(WORDS).map(AsRef::as_ref).collect();
    words.join(" ").chars().take(LONGEST).collect()
}

/// Such as "2.4.1" in "firewalld 2.4.1 (stable)", or "258" in "systemd 258 (258.1-1.fc45)".
pub fn version(pc: &Pc, program: &str) -> String {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[\sv:])([0-9]+(?:\.[0-9]+)*)\b").expect("a fixed pattern"));
    // without "-t", this one opens a window
    let text_only = (program == crate::vaults::PROGRAM).then_some("-t");
    let said = pc.ask(3.0, &[], [program].into_iter().chain(text_only).chain(["--version"]));
    let line = said.out.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    NUMBER.captures(line).filter(|_| said.code == 0).map_or(String::new(), |m| m[1].into())
}

/// "x" for each word. The names of parts stay in JSON.
fn form(text: &str) -> String {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""\w+"\s*:|[\p{L}\p{N}_]+"#).expect("a fixed pattern"));
    WORD.replace_all(text, |m: &Captures| if m[0].ends_with(':') { m[0].to_string() } else { "x".into() }).into_owned()
}

/// Notes whether an answer made sense.
/// parts: the parts of the window that need it. cmd: the question, and first in it the program.
pub fn note<S: AsRef<str>>(pc: &Pc, parts: &'static [&'static str], cmd: &[S], said: &str, understood: bool) {
    let private = PRIVATE.contains(&cmd.first().map_or("", AsRef::as_ref));
    noted(pc, parts, cmd, &|| if private { form(said) } else { said.into() }, understood);
}

fn noted<S: AsRef<str>>(pc: &Pc, parts: &'static [&'static str], cmd: &[S], said: &dyn Fn() -> String, understood: bool) {
    let key = question(cmd);
    if understood {
        notes(pc).remove(&key);
        return;
    }
    if notes(pc).contains_key(&key) {
        return;
    }
    let program = cmd.first().map_or("", AsRef::as_ref);
    let version = version(pc, program);
    note_with(pc, parts, &key, program, version, &said());
}

/// Keeps an answer that nobody understands.
pub(crate) fn note_with(pc: &Pc, parts: &'static [&'static str], question: &str, program: &str, version: String, said: &str) {
    let name = NAMES.iter().find(|(own, _)| *own == program).map_or(program, |(_, name)| name);
    let lines = said.lines().filter(|line| !line.trim().is_empty()).take(LINES).map(|line| printable(line, LONGEST));
    let odd = Odd { parts, program: name.into(), version, said: lines.collect::<Vec<_>>().join("\n") };
    notes(pc).insert(question.into(), odd);
}

/// Did it refuse because it doesn't know what was asked?
pub fn unknown(errors: &str) -> bool {
    UNKNOWN.is_match(errors)
}

/// Asks a program, and reads its answer. read: None when it makes no sense.
/// None: there was no answer, or not one that anybody understands. The second is noted.
pub fn ask<T>(pc: &Pc, parts: &'static [&'static str], limit: f64, cmd: &[&str], read: impl FnOnce(&str) -> Option<T>) -> Option<T> {
    ask_or(pc, parts, limit, cmd, read).ok()
}

/// The same, and otherwise the number that the program ended with. 0: it said something else than expected.
pub fn ask_or<T>(pc: &Pc, parts: &'static [&'static str], limit: f64, cmd: &[&str], read: impl FnOnce(&str) -> Option<T>) -> Result<T, i32> {
    let said = pc.ask(limit, &[], cmd);
    let out = said.out.trim();
    if said.code != 0 {
        if unknown(&said.errors) {
            // it only says what it doesn't know, so the words of it can stay
            noted(pc, parts, cmd, &|| said.errors.clone(), false);
        }
        return Err(said.code);
    }
    let found = read(out);
    note(pc, parts, cmd, out, found.is_some());
    found.ok_or(0)
}

/// For answers in JSON. fits: does it have what is looked for?
pub fn json(pc: &Pc, parts: &'static [&'static str], limit: f64, cmd: &[&str], fits: impl FnOnce(&Value) -> bool) -> Option<Value> {
    ask(pc, parts, limit, cmd, |out| serde_json::from_str(out).ok().filter(fits))
}

/// Is this a list, and does something in it have this part? An empty list is fine.
pub fn rows_with(said: &Value, part: &str) -> bool {
    said.as_array().is_some_and(|rows| rows.is_empty() || rows.iter().any(|row| row.get(part).is_some()))
}

/// Lines of which at least one was understood, or that aren't there at all.
pub fn some_of<T>(out: &str, found: Vec<T>) -> Option<Vec<T>> {
    (!found.is_empty() || out.trim().is_empty()).then_some(found)
}

/// Whose answers this part of the window couldn't understand: each program once, with its version.
pub fn at(pc: &Pc, part: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for odd in notes(pc).values().filter(|odd| odd.parts.contains(&part)) {
        let name = format!("{} {}", odd.program, odd.version).trim().to_string();
        if !found.contains(&name) {
            found.push(name);
        }
    }
    found
}

/// All of it, for the help report.
pub fn all(pc: &Pc) -> Vec<String> {
    let one = |(question, odd): (&String, &Odd)| {
        let said = if odd.said.is_empty() { "-".into() } else { odd.said.replace('\n', "\n    ") };
        format!("{} {}: {question}\n    {said}", odd.program, if odd.version.is_empty() { "?" } else { &odd.version })
    };
    notes(pc).iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    const HERE: &[&str] = &["DRIVES"];
    const CMD: [&str; 3] = ["lsblk", "--json", "-b"];

    fn home(code: i32, out: &'static str, errors: &'static str) -> Home {
        let mut home = Home::new();
        let answers = move |cmd: &[&str]| match cmd {
            ["lsblk", "--version"] => Some((0, "lsblk from util-linux 2.41.1\n".into())),
            ["lsblk", ..] => Some((code, out.into())),
            _ => None,
        };
        home.pc = home.pc.clone().answers(answers).errors(move |_| errors.into());
        home
    }

    fn drives(pc: &Pc) -> Option<Value> {
        json(pc, HERE, 5.0, &CMD, |said| said.get("blockdevices").is_some_and(|all| rows_with(all, "path")))
    }

    #[test]
    fn an_answer_that_makes_sense_isnt_noted() {
        for fine in [r#"{"blockdevices": []}"#, r#"{"blockdevices": [{"path": "/dev/sda", "new": 1}]}"#] {
            let home = home(0, fine, "");
            assert!(drives(&home.pc).is_some());
            assert!(at(&home.pc, "DRIVES").is_empty());
        }
    }

    #[test]
    fn one_that_makes_none_is_noted_with_the_version_and_only_where_it_matters() {
        for odd in ["", "NAME SIZE\nsda 1T", r#"{"devices": []}"#, r#"{"blockdevices": [{"place": "/dev/sda"}]}"#] {
            let home = home(0, odd, "");
            assert_eq!(drives(&home.pc), None, "{odd}");
            assert_eq!(at(&home.pc, "DRIVES"), ["util-linux 2.41.1"], "{odd}");
            assert!(at(&home.pc, "FIREWALL").is_empty());
            let all = all(&home.pc).join("\n");
            assert!(all.starts_with("util-linux 2.41.1: lsblk --json -b\n    "), "{all}");
            // only the form of it: drives have names that people gave them
            assert!(all.contains(form(odd).lines().next().unwrap_or("-")) && !all.contains("sda"), "{all}");
        }
    }

    #[test]
    fn an_option_that_is_gone_is_noted_and_other_trouble_isnt() {
        let gone = home(1, "", "lsblk: unrecognized option '--json'\nTry 'lsblk --help'");
        assert_eq!(drives(&gone.pc), None);
        assert_eq!(at(&gone.pc, "DRIVES").len(), 1);
        assert!(all(&gone.pc)[0].contains("unrecognized option"));
        for errors in ["", "lsblk: permission denied", "Failed to connect to bus: No such file or directory"] {
            let home = home(1, "", errors);
            assert_eq!(drives(&home.pc), None);
            assert!(at(&home.pc, "DRIVES").is_empty(), "{errors}");
        }
        let missing = Home::new();
        assert_eq!(drives(&missing.pc), None);
        assert!(at(&missing.pc, "DRIVES").is_empty());
    }

    #[test]
    fn names_of_networks_and_people_arent_kept() {
        let mut home = Home::new();
        home.pc = home.pc.clone().answers(|cmd| Some((0, if cmd[1] == "--version" { "nmcli tool, version 1.60.0".into() } else { String::new() })));
        note(&home.pc, HERE, &["nmcli", "device"], "yes|72|WPA2|Samuels Höhle\n{\"ssid\": \"Samuel\"}", false);
        assert_eq!(all(&home.pc), ["NetworkManager 1.60.0: nmcli device\n    x|x|x|x x\n    {\"ssid\": \"x\"}"]);
        // a network can be called like a complaint
        note(&home.pc, HERE, &["nmcli", "radio"], "yes|Unknown device of Samuel", false);
        assert!(!all(&home.pc)[1].contains("Samuel"));
    }

    #[test]
    fn what_a_program_complains_about_stays_in_words() {
        let mut home = Home::new();
        let answers = |cmd: &[&str]| Some(if cmd[1] == "--version" { (0, "nmcli tool, version 1.60.0".into()) } else { (2, String::new()) });
        home.pc = home.pc.clone().answers(answers).errors(|_| "Error: invalid field 'WIFI'; allowed fields: A".into());
        assert_eq!(ask(&home.pc, HERE, 5.0, &["nmcli", "radio"], |_| Some(())), None);
        assert!(all(&home.pc)[0].contains("invalid field 'WIFI'"));
    }

    #[test]
    fn a_later_answer_that_makes_sense_takes_the_note_away() {
        let home = home(0, "?", "");
        drives(&home.pc);
        let copy = home.pc.clone();
        assert_eq!(at(&copy, "DRIVES").len(), 1);
        note(&copy, HERE, &CMD, "", true);
        assert!(at(&home.pc, "DRIVES").is_empty());
    }

    #[test]
    fn versions_as_programs_say_them() {
        for (said, number) in [
            ("2.4.1", "2.4.1"),
            ("systemd 258 (258.1-1.fc45)\n+PAM +AUDIT", "258"),
            ("nftables v1.1.3 (Commodore Bullmoose #4)", "1.1.3"),
            ("ClamAV 1.4.3/27800/Thu Dec 24 08:00:00 2026", "1.4.3"),
            ("nmcli tool, version 1.54.0", "1.54.0"),
            ("bluetoothctl: 5.84", "5.84"),
            ("Docker version 29.1.3, build f52814d", "29.1.3"),
            ("snap    2.72\nsnapd   2.72", "2.72"),
            ("usage: something", ""),
        ] {
            let mut home = Home::new();
            home.pc = home.pc.clone().answers(move |_| Some((0, said.into())));
            assert_eq!(version(&home.pc, "tool"), number, "{said}");
        }
    }
}
