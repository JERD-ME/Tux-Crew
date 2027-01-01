// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Suricata looks at what goes over the network and writes down what looks like an attack. It only reports here: nothing is blocked.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crew_base::ended;
use crew_base::suricata::is_card;
use crew_base::text::reason;
use serde_json::Value;

use crate::bans::address;
use crate::helper::{Helper, Step, WRONG};
use crate::own::Own;

const SERVICE: &str = "suricata.service";
const SETTINGS: &str = "/etc/suricata/suricata.yaml";
/// With what the service starts it, on Fedora and its relatives.
const OPTIONS: &str = "/etc/sysconfig/suricata";
const MUTED: &str = "/etc/suricata/threshold.config";
const RULES: &str = "/var/lib/suricata/rules/suricata.rules";
/// Its log also has every connection. So much of its end is read.
const LOG_END: u64 = 1 << 30;
/// So many addresses are named for each alert.
const PAIRS: usize = 8;

/// A setting of the first level, such as "default-log-dir: /var/log/suricata/".
fn setting<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let value = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
    Some(value.split(" #").next().unwrap_or_default().trim().trim_matches(['"', '\''])).filter(|value| !value.is_empty())
}

/// The lines of one part, such as "af-packet:", that aren't comments, with their numbers.
fn part<'a>(text: &'a str, name: &str) -> Vec<(usize, &'a str)> {
    let mut lines = text.lines().enumerate().skip_while(|(_, line)| line.strip_prefix(name).is_none_or(|rest| !rest.starts_with(':'))).skip(1);
    let more = lines.by_ref().take_while(|(_, line)| line.is_empty() || line.starts_with([' ', '#', '-']));
    more.filter(|(_, line)| !line.trim_start().starts_with('#')).collect()
}

/// Where the settings say which network card it looks at.
#[derive(Debug, PartialEq)]
enum Card {
    /// The line in the settings, and the name.
    Settings(usize, String),
    Options(String),
}

impl Card {
    fn name(&self) -> &str {
        match self {
            Card::Settings(_, name) | Card::Options(name) => name,
        }
    }
}

/// "-i eth0" in what the service starts it with. Gives back where the name begins and ends.
fn chosen(text: &str) -> Option<(usize, usize)> {
    let start = text.lines().map(|line| line.as_ptr() as usize - text.as_ptr() as usize).find(|at| text[*at..].starts_with("OPTIONS="))?;
    let line = &text[start..start + text[start..].lines().next()?.len()];
    let begin = ["-i ", "--af-packet="].iter().find_map(|word| Some(line.find(word)? + word.len()))?;
    let begin = begin + line[begin..].len() - line[begin..].trim_start().len();
    let long = line[begin..].find([' ', '"', '\'']).unwrap_or(line.len() - begin);
    is_card(&line[begin..begin + long]).then_some((start + begin, start + begin + long))
}

fn card(h: &Helper) -> Option<Card> {
    if let Some(text) = h.pc.read(OPTIONS)
        && let Some((from, to)) = chosen(&text)
    {
        return Some(Card::Options(text[from..to].into()));
    }
    let text = h.pc.read(SETTINGS)?;
    let (at, name) = part(&text, "af-packet").into_iter().find_map(|(at, line)| Some((at, line.trim_start().strip_prefix("- interface:")?)))?;
    let name = name.split('#').next().unwrap_or_default().trim().trim_matches('"');
    // that one is for all others, and no card
    is_card(name).then(|| Card::Settings(at, name.into())).filter(|card| card.name() != "default")
}

/// Does it stand in the way of the traffic, so that it could block something, or everything when it ends?
fn is_inline(h: &Helper, start: &str) -> bool {
    let words: Vec<&str> = start.split_whitespace().collect();
    let copies = |line: &str| {
        let mode = line.trim().trim_start_matches("- ").strip_prefix("copy-mode:").map(|mode| mode.split('#').next().unwrap_or_default().trim());
        mode.is_some_and(|mode| ["ips", "tap"].contains(&mode.trim_matches(['"', '\''])))
    };
    words.iter().any(|word| word.starts_with("-q"))
        || h.pc.read(SETTINGS).is_some_and(|text| part(&text, "af-packet").iter().any(|(_, line)| copies(line)))
}

/// Does it do that here, with the settings and the service of now?
pub fn stands_between(h: &Helper) -> bool {
    is_inline(h, &(h.unit("ExecStart", SERVICE) + &h.pc.read(OPTIONS).unwrap_or_default()))
}

fn log(h: &Helper) -> PathBuf {
    let text = h.pc.read(SETTINGS).unwrap_or_default();
    Path::new(setting(&text, "default-log-dir").filter(|path| path.starts_with('/')).unwrap_or("/var/log/suricata")).join("eve.json")
}

/// The list of what isn't reported.
fn muted_file(h: &Helper) -> PathBuf {
    let text = h.pc.read(SETTINGS).unwrap_or_default();
    setting(&text, "threshold-file").filter(|path| path.starts_with("/etc/")).unwrap_or(MUTED).into()
}

/// "suppress gen_id 1, sig_id 2210020, track by_src, ip 192.0.2.7": the group, the signature, and what stands behind them.
fn muted(line: &str) -> Option<(String, String, Vec<String>)> {
    let mut parts = line.trim().strip_prefix("suppress ")?.split(',').map(|part| part.split_whitespace().collect::<Vec<_>>());
    let (group, signature) = (parts.next()?, parts.next()?);
    let number = |part: &[&str], name: &str| match *part {
        [key, value] if key == name && value.bytes().all(|b| b.is_ascii_digit()) => Some(value.to_string()),
        _ => None,
    };
    Some((number(&group, "gen_id")?, number(&signature, "sig_id")?, parts.map(|part| part.join(" ")).collect()))
}

/// look-suricata: is it running, on which card, with which rules, and what has it found?
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    let runs = h.systemd_says("is-active", SERVICE);
    h.say(format!("@@ runs {}", if runs { "yes" } else { "no" }));
    h.say(format!("@@ starts {}", if h.systemd_says("is-enabled", SERVICE) { "yes" } else { "no" }));
    if runs && let Ok(bytes) = h.unit("MemoryCurrent", SERVICE).parse::<u64>() {
        h.say(format!("@@ memory {bytes}"));
    }
    if let Some(card) = card(h) {
        h.say(format!("@@ card {}", card.name()));
    }
    if stands_between(h) {
        h.say("@@ inline");
    }
    if let Ok(file) = File::open(h.pc.path(RULES)) {
        let when = file.metadata().map(|about| std::os::unix::fs::MetadataExt::mtime(&about)).unwrap_or_default();
        let many = BufReader::new(file).split(b'\n').map_while(Result::ok).filter(|line| line.starts_with(b"alert ")).count();
        h.say(format!("@@ rules {many} {when}"));
    }
    h.say("@@ muted");
    for (group, signature, more) in h.pc.read(muted_file(h)).unwrap_or_default().lines().filter_map(muted) {
        h.row(&[&group, &signature, &more.join(", ")]);
    }
    alerts(h);
    Ok(())
}

#[derive(Default)]
struct Alert {
    many: u64,
    first: String,
    last: String,
    text: [String; 4],
    pairs: BTreeMap<String, u64>,
}

fn alerts(h: &Helper) {
    let Ok(mut file) = File::open(h.pc.path(log(h))) else { return h.say("@@ no-log") };
    let long = file.metadata().map_or(0, |about| about.len());
    let mut lines = BufReader::with_capacity(1 << 20, &mut file);
    if long > LOG_END {
        let mut half = vec![];
        let _ = lines.seek(SeekFrom::Start(long - LOG_END)).and_then(|_| lines.read_until(b'\n', &mut half));
    }
    let mut all: BTreeMap<(String, String), Alert> = BTreeMap::new();
    let (mut since, mut counted) = (String::new(), None);
    let mut line = vec![];
    while lines.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        let has = |word: &[u8]| line.windows(word.len()).any(|part| part == word);
        // most of the lines are about something else, and reading all of them would take long
        let front = &line[..line.len().min(400)];
        let is = |word: &[u8]| front.windows(word.len()).any(|part| part == word);
        let first = since.is_empty();
        if (first || is(b"\"event_type\":\"alert\"") && has(b"\"signature_id\"") || is(b"\"event_type\":\"stats\""))
            && let Ok(one) = serde_json::from_slice::<Value>(&line)
        {
            let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
            let when = text(&one["timestamp"]);
            if first {
                since = when.clone();
            }
            if one["event_type"] == "stats" {
                let number = |name: &str| one["stats"]["capture"][name].as_u64();
                counted = number("kernel_packets").map(|all| (all, number("kernel_drops").unwrap_or(0))).or(counted);
            } else if one["event_type"] == "alert" {
                let about = &one["alert"];
                let entry = all.entry((about["gid"].to_string(), about["signature_id"].to_string())).or_default();
                if entry.many == 0 {
                    entry.first = when.clone();
                }
                (entry.many, entry.last) = (entry.many + 1, when);
                entry.text = [about["severity"].to_string(), text(&about["action"]), text(&about["category"]), text(&about["signature"])];
                let port = one["dest_port"].as_u64().map(|port| format!(" {port}")).unwrap_or_default();
                *entry.pairs.entry(format!("{} {}{port}", text(&one["src_ip"]), text(&one["dest_ip"]))).or_default() += 1;
            }
        }
        line.clear();
    }
    if let Some((all, lost)) = counted {
        h.say(format!("@@ counted {all} {lost}"));
    }
    h.say(format!("@@ alerts {since}"));
    for ((group, signature), alert) in &all {
        let mut pairs: Vec<_> = alert.pairs.iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let pairs = pairs.iter().take(PAIRS).map(|(pair, many)| format!("{many} {pair}")).collect::<Vec<_>>().join(";");
        let many = alert.many.to_string();
        let clean = |text: &str| text.replace(['\t', '\n'], " ");
        let texts = [&alert.first, &alert.last, &alert.text[0], &alert.text[1], &alert.text[2], &pairs, &alert.text[3]].map(|text| clean(text));
        h.row(&[&group[..], signature, &many].into_iter().chain(texts.iter().map(String::as_str)).collect::<Vec<_>>());
    }
}

/// suricata rules | suricata card <name> | suricata mute|unmute <group> <signature> [<address>]
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["suricata"])?;
    match *words {
        ["rules"] => {
            h.needs(&["suricata-update"])?;
            h.step(&["suricata-update"])?;
            reload(h)
        }
        ["card", name] if is_card(name) => use_card(h, name),
        [what @ ("mute" | "unmute"), group, signature, ref more @ ..] => mute(h, what == "mute", group, signature, more),
        _ => h.unsupported(),
    }
}

/// Without a break: what goes over the network meanwhile is looked at with the old rules.
fn reload(h: &Helper) -> Step {
    if !h.systemd_says("is-active", SERVICE) {
        h.say("It counts as soon as Suricata runs.");
        return Ok(());
    }
    h.step(&["systemctl", "reload", SERVICE])?;
    h.say("Suricata reads its rules again. With a large collection, that takes up to a minute.");
    Ok(())
}

fn folder(h: &Helper, file: &Path) -> Result<(Own, String), i32> {
    let (top, name) = (file.parent().unwrap_or(Path::new("/")), file.file_name().unwrap_or_default().to_string_lossy().into_owned());
    match Own::of_service(&h.pc, top) {
        Ok(folder) => Ok((folder, name)),
        Err(e) => h.end(ended::FAILED, format!("{}: {}. Nothing has changed.", top.display(), reason(&e))),
    }
}

fn failed(h: &Helper, file: &Path, e: &std::io::Error) -> Step {
    h.end(ended::FAILED, format!("{}: {}. Nothing has changed.", file.display(), reason(e)))
}

fn use_card(h: &Helper, name: &str) -> Step {
    if !h.pc.exists(format!("/sys/class/net/{name}")) {
        return h.end(WRONG, format!("Refused: this PC has no network card {name}."));
    }
    let Some(now) = card(h) else {
        return h.end(ended::MISSING, "The settings of Suricata don't say which network card it looks at in a way that this app knows.");
    };
    if now.name() == name {
        h.say(format!("Suricata is set to {name} already."));
        return Ok(());
    }
    let file = Path::new(if matches!(now, Card::Options(_)) { OPTIONS } else { SETTINGS });
    h.spare(&[file])?;
    let (folder, short) = folder(h, file)?;
    let old = folder.read(&short).or_else(|e| failed(h, file, &e).and(Err(ended::FAILED)))?;
    let new = match &now {
        Card::Options(_) => {
            let Some((from, to)) = chosen(&old) else { return h.unsupported() };
            format!("{}{name}{}", &old[..from], &old[to..])
        }
        Card::Settings(at, before) => {
            let change = |(n, line): (usize, &str)| if n == *at { line.replacen(before, name, 1) } else { line.into() };
            old.lines().enumerate().map(change).collect::<Vec<_>>().join("\n") + "\n"
        }
    };
    if let Err(e) = folder.replace(&short, &new) {
        return failed(h, file, &e);
    }
    h.say(format!("{}: {} is {name} now.", file.display(), now.name()));
    if !h.systemd_says("is-active", SERVICE) {
        h.say("It counts as soon as Suricata runs.");
        return Ok(());
    }
    let restart = || h.run(&["systemctl", "restart", SERVICE]) && h.systemd_says("is-active", SERVICE);
    if restart() {
        h.say(format!("Suricata looks at {name} now. It takes a while until it has read all of its rules."));
        return Ok(());
    }
    let back = folder.replace(&short, &old).is_ok() && restart();
    h.end(
        ended::FAILED,
        if back {
            "Suricata doesn't start with that. It is as it was before."
        } else {
            "Suricata doesn't start with that, and going back didn't work, either."
        },
    )
}

fn mute(h: &Helper, on: bool, group: &str, signature: &str, more: &[&str]) -> Step {
    let number = |text: &str| (1..=10).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    let more = match *more {
        [] => vec![],
        [from] => vec!["track by_src".into(), format!("ip {}", address(h, from)?)],
        _ => return h.unsupported(),
    };
    if !number(group) || !number(signature) {
        return h.unsupported();
    }
    let file = muted_file(h);
    h.spare(&[&file])?;
    let (folder, short) = folder(h, &file)?;
    let there = folder.has(&short);
    let old = if there { folder.read(&short).or_else(|e| failed(h, &file, &e).and(Err(ended::FAILED)))? } else { String::new() };
    let is_it = |line: &&str| muted(line).is_some_and(|(g, s, rest)| g == group && s == signature && rest == more);
    let mut lines: Vec<&str> = old.lines().filter(|line| !is_it(line)).collect();
    if !on && lines.len() == old.lines().count() {
        return h.end(ended::MISSING, format!("{} doesn't say that any more. Nothing has changed.", file.display()));
    }
    let line = [vec![format!("suppress gen_id {group}"), format!("sig_id {signature}")], more.clone()].concat().join(", ");
    if on {
        lines.push(&line);
    }
    let new = lines.join("\n") + "\n";
    let done = if there { folder.replace(&short, new) } else { folder.put(&short, 0o644, new) };
    if let Err(e) = done {
        return failed(h, &file, &e);
    }
    h.say(format!("{} {}: {line}", if on { "Written into" } else { "Taken out of" }, file.display()));
    reload(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const YAML: &str = "%YAML 1.1\n---\nvars:\n  x: y\ndefault-log-dir: /var/log/suricata/\naf-packet:\n  - interface: eth0\n    # copy-mode: ips\n    cluster-id: 99\n  - interface: default\naf-xdp:\n  - interface: default\n# threshold-file: /x\n";

    fn event(kind: &str, when: &str, more: &str) -> String {
        format!("{{\"timestamp\":\"{when}\",\"event_type\":\"{kind}\",\"src_ip\":\"192.0.2.7\",\"dest_ip\":\"192.0.2.8\",{more}}}\n")
    }

    fn bench(active: bool) -> Bench {
        let b = Bench::new();
        b.pc.put(SETTINGS, YAML);
        b.program(
            "systemctl",
            &format!("[ $1 = show ] && echo 5000000 && exit 0; echo \"RAN $*\" >&2; [ $1 != is-active ] || exit {}", if active { 0 } else { 3 }),
        );
        b.tells(&["suricata", "suricata-update"]);
        b
    }

    #[test]
    fn what_it_has_found() {
        let b = bench(true);
        let mut h = b.helper();
        let alert = |gid: u32, sid: u32, text: &str| {
            format!(
                "\"dest_port\":4444,\"proto\":\"UDP\",\"alert\":{{\"action\":\"allowed\",\"gid\":{gid},\"signature_id\":{sid},\"rev\":2,\"signature\":\"{text}\",\"category\":\"A Trojan\",\"severity\":1}}"
            )
        };
        let log = [
            event("flow", "2026-12-31T10:00:00.1+0000", "\"x\":1"),
            event("alert", "2026-12-31T11:00:00.1+0000", &alert(1, 7, "ET BAD\\tthing")),
            event("stats", "2026-12-31T11:30:00.1+0000", "\"stats\":{\"capture\":{\"kernel_packets\":900,\"kernel_drops\":4}}"),
            event("alert", "2026-12-31T12:00:00.1+0000", &alert(1, 7, "ET BAD\\tthing")),
            "half a line \"event_type\":\"alert\" \"signature_id\"\n".into(),
        ];
        b.pc.put("/var/log/suricata/eve.json", log.concat());
        b.pc.put(MUTED, "# suppress gen_id 1, sig_id 5\nsuppress gen_id 1, sig_id 2, track by_src, ip 192.0.2.0/24\nthreshold gen_id 1\n");
        b.pc.put(RULES, "# x\nalert tcp x\nalert udp y\n");
        h.act("look-suricata").unwrap();
        let said = b.said();
        let rules = said.lines().find(|line| line.starts_with("@@ rules 2 ")).unwrap_or_default();
        let want = "@@ muted\n1\t2\ttrack by_src, ip 192.0.2.0/24\n@@ counted 900 4\n@@ alerts 2026-12-31T10:00:00.1+0000\n\
             1\t7\t2\t2026-12-31T11:00:00.1+0000\t2026-12-31T12:00:00.1+0000\t1\tallowed\tA Trojan\t2 192.0.2.7 192.0.2.8 4444\tET BAD thing\n";
        assert_eq!(said, format!("@@ runs yes\n@@ starts yes\n@@ memory 5000000\n@@ card eth0\n{rules}\n{want}"));
        assert!(!rules.is_empty());
    }

    #[test]
    fn where_it_looks() {
        let b = bench(false);
        let h = b.helper();
        assert_eq!(card(&h), Some(Card::Settings(6, "eth0".into())));
        assert!(!is_inline(&h, "/usr/bin/suricata -c x"));
        assert!(is_inline(&h, "/usr/bin/suricata -c x -q 0"));
        b.pc.put(SETTINGS, YAML.replace("# copy-mode: ips", "copy-mode: ips # blocks"));
        assert!(is_inline(&h, ""));
        b.pc.put(OPTIONS, "# -i no\nOPTIONS=\"-i eth9 --user suricata \"\nX=\"-i eth1\"\n");
        assert_eq!(card(&h), Some(Card::Options("eth9".into())));
        b.pc.put(OPTIONS, "OPTIONS=\"--af-packet --user suricata\"\n");
        b.pc.put(SETTINGS, "af-packet:\n  - interface: default\n");
        assert_eq!(card(&h), None);
    }

    #[test]
    fn another_card() {
        let b = bench(true);
        b.pc.put("/sys/class/net/enp5s0/x", "");
        let mut h = b.helper();
        assert_eq!(h.act("suricata card wlan0"), Err(WRONG));
        assert_eq!(h.act("suricata card enp5s0"), Ok(()));
        assert_eq!(b.pc.read(SETTINGS).unwrap(), YAML.replace("eth0", "enp5s0"));
        assert!(b.said().contains("RAN restart suricata.service"));
        b.pc.put(OPTIONS, "OPTIONS=\"-i eth0 --user suricata \"\nA=1\n");
        assert_eq!(h.act("suricata card enp5s0"), Ok(()));
        assert_eq!(b.pc.read(OPTIONS).unwrap(), "OPTIONS=\"-i enp5s0 --user suricata \"\nA=1\n");
        // it doesn't start with the new one
        b.pc.put("/sys/class/net/eth7/x", "");
        b.program("systemctl", "[ $1 != restart ]");
        assert_eq!(h.act("suricata card eth7"), Err(ended::FAILED));
        assert!(b.pc.read(OPTIONS).unwrap().contains("-i enp5s0 "));
    }

    #[test]
    fn rules_and_what_is_left_out() {
        let b = bench(true);
        let mut h = b.helper();
        assert_eq!(h.act("suricata rules"), Ok(()));
        let said = b.said();
        assert!(said.contains("suricata-update") && said.contains("RAN reload suricata.service"), "{said}");
        assert_eq!(h.act("suricata mute 1 2210020"), Ok(()));
        assert_eq!(b.pc.read(MUTED).unwrap(), "suppress gen_id 1, sig_id 2210020\n");
        assert_eq!(h.act("suricata mute 1 2210020 192.0.2.7"), Ok(()));
        assert_eq!(h.act("suricata mute 1 2210020"), Ok(()));
        assert_eq!(b.pc.read(MUTED).unwrap(), "suppress gen_id 1, sig_id 2210020, track by_src, ip 192.0.2.7\nsuppress gen_id 1, sig_id 2210020\n");
        assert_eq!(h.act("suricata unmute 1 2210020 192.0.2.7"), Ok(()));
        assert_eq!(b.pc.read(MUTED).unwrap(), "suppress gen_id 1, sig_id 2210020\n");
        assert_eq!(h.act("suricata unmute 1 2210020 192.0.2.7"), Err(ended::MISSING));
        for wrong in ["mute 1 x", "mute 1 2 x", "mute 1", "card -x", "x", ""] {
            assert!(h.act(&format!("suricata {wrong}")).is_err(), "{wrong}");
        }
        let b = bench(false);
        assert_eq!(b.helper().act("suricata mute 1 5"), Ok(()));
        assert!(b.said().contains("as soon as Suricata runs"));
    }
}
