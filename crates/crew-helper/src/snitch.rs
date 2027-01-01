// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The rules and settings of OpenSnitch. Its service sees at once when one of its files changes.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use crew_base::snitch::{PROGRAM, RULES, SETTINGS, UNITS, is_file, is_host, name};
use crew_base::text::{date, reason};
use crew_base::{base64, ended};
use serde_json::{Value, json};

use crate::helper::{Helper, Step, WRONG};
use crate::look::harmless;
use crate::own::Own;

/// So many rules are shown.
const MOST: usize = 2000;

fn settings(h: &Helper) -> Option<Value> {
    let (folder, file) = SETTINGS.rsplit_once('/').expect("a path");
    serde_json::from_str(&Own::open(&h.pc, folder).ok()?.read(file).ok()?).ok()
}

/// The folder with the rules. Err: they are kept in one that this app leaves alone, because it isn't one of the system's.
fn folder(h: &Helper) -> Result<String, String> {
    let chosen = settings(h).and_then(|all| Some(all["Rules"]["Path"].as_str()?.trim_end_matches('/').to_string())).filter(|path| !path.is_empty());
    let path = chosen.unwrap_or_else(|| RULES.into());
    if path.starts_with("/etc/") && !path.split('/').any(|part| part == "..") { Ok(path) } else { Err(path) }
}

fn known_folder(h: &Helper) -> Result<String, i32> {
    folder(h).or_else(|path| h.end(ended::HELD, format!("OpenSnitch keeps its rules in {path}, and this app only changes those in /etc.")))
}

/// The files with rules in them.
fn files(h: &Helper, folder: &str) -> Vec<String> {
    let all = h.pc.list(folder);
    let mut names: Vec<String> = all.iter().filter_map(|path| Some(path.file_name()?.to_str()?.to_string())).filter(|name| is_file(name)).collect();
    names.sort();
    names
}

/// look-snitch: does it run, what does it do by itself, and which rules are there?
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    h.needs(&[PROGRAM])?;
    let says = |what: &str| if UNITS.iter().any(|unit| h.systemd_says(what, unit)) { "yes" } else { "no" };
    h.say("@@ state");
    h.say(format!("runs {}", says("is-active")));
    h.say(format!("starts {}", says("is-enabled")));
    if let Some(all) = settings(h) {
        for (word, value) in [("address", &all["Server"]["Address"]), ("default", &all["DefaultAction"]), ("lasts", &all["DefaultDuration"])] {
            h.say(format!("{word} {}", String::from_utf8_lossy(&harmless(value.as_str().unwrap_or_default().replace('\n', " ").as_bytes()))));
        }
    }
    let folder = match folder(h) {
        Ok(folder) => folder,
        Err(path) => {
            h.say("@@ elsewhere");
            h.row(&[&path]);
            return Ok(());
        }
    };
    let own = match Own::open(&h.pc, &folder) {
        Ok(own) => own,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                h.say("@@ unreadable");
            }
            return Ok(());
        }
    };
    let names = files(h, &folder);
    h.say("@@ rules");
    let mut damaged = 0;
    for name in names.iter().take(MOST) {
        // on one line, whatever it looked like
        match own.read(name).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
            Some(rule) => h.row(&[name, &rule.to_string()]),
            None => damaged += 1,
        }
    }
    if damaged > 0 {
        h.say(format!("@@ damaged {damaged}"));
    }
    if names.len() > MOST {
        h.say(format!("@@ more {}", names.len() - MOST));
    }
    Ok(())
}

/// snitch rule <file> <on|off|delete> | snitch add <allow|deny> <program> [<host>] | snitch default <allow|deny>
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&[PROGRAM])?;
    let text = |word: &str| base64::decode(word).and_then(|text| String::from_utf8(text).ok());
    match *words {
        ["rule", file, what @ ("on" | "off" | "delete")] => match text(file).filter(|file| is_file(file)) {
            Some(file) => rule(h, &file, what),
            None => h.unsupported(),
        },
        ["add", what @ ("allow" | "deny"), program, ref host @ ..] if host.len() < 2 => {
            let host = host.first().map(|host| text(host).filter(|host| is_host(host)));
            match (text(program), host) {
                (Some(program), None) => add(h, what, &program, None),
                (Some(program), Some(Some(host))) => add(h, what, &program, Some(&host)),
                _ => h.unsupported(),
            }
        }
        ["default", what @ ("allow" | "deny")] => {
            let (folder, file) = SETTINGS.rsplit_once('/').expect("a path");
            edit(h, folder, file, &mut |all| all["DefaultAction"] = what.into())
        }
        _ => h.unsupported(),
    }
}

/// Changes one thing in a file, and leaves the rest as it is.
fn edit(h: &Helper, folder: &str, file: &str, how: &mut dyn FnMut(&mut Value)) -> Step {
    let path = format!("{folder}/{file}");
    h.spare(&[Path::new(&path)])?;
    let own = Own::open(&h.pc, folder).or_else(|e| h.end(ended::FAILED, format!("{folder}: {}", reason(&e))))?;
    let text = own.read(file).or_else(|e| h.end(ended::MISSING, format!("{path}: {}", reason(&e))))?;
    let mut all = match serde_json::from_str::<Value>(&text) {
        Ok(all) if all.is_object() => all,
        _ => return h.end(ended::DAMAGED, format!("{path} is damaged. Nothing has changed.")),
    };
    how(&mut all);
    let text = serde_json::to_string_pretty(&all).expect("it was JSON before") + "\n";
    own.replace(file, &text).and_then(|()| own.again(file)).or_else(|e| h.end(ended::FAILED, format!("{path}: {}", reason(&e))))?;
    h.say(format!("Written: {path}"));
    Ok(())
}

fn rule(h: &Helper, file: &str, what: &str) -> Step {
    let folder = known_folder(h)?;
    if what != "delete" {
        return edit(h, &folder, file, &mut |all| all["enabled"] = (what == "on").into());
    }
    let path = format!("{folder}/{file}");
    h.spare(&[Path::new(&path)])?;
    let own = Own::open(&h.pc, &folder).or_else(|e| h.end(ended::FAILED, format!("{folder}: {}", reason(&e))))?;
    if !own.is_file(file) {
        return h.end(ended::MISSING, "This rule isn't there any more.");
    }
    // OpenSnitch forgets a rule by the name of its file. One that has another name inside would go on counting, so it is switched off before
    let text = own.read(file).unwrap_or_default();
    let inside = serde_json::from_str::<Value>(&text).ok().filter(Value::is_object);
    let counts_on = |rule: &Value| rule["name"].as_str().is_none_or(|name| format!("{name}.json") != file) && rule["enabled"] != false;
    if inside.as_ref().is_some_and(counts_on) {
        edit(h, &folder, file, &mut |all| all["enabled"] = false.into())?;
        // it reads the file a moment after it has changed, and has to find it then
        std::thread::sleep(Duration::from_secs(if h.pc.made_up() { 0 } else { 2 }));
    }
    own.remove(file).or_else(|e| h.end(ended::FAILED, format!("{path}: {}", reason(&e))))?;
    h.say(format!("Deleted: {path}"));
    Ok(())
}

/// What a rule compares, and with what.
fn parts(operator: &Value) -> Vec<(Value, Value)> {
    let all = operator["list"].as_array().cloned().unwrap_or_else(|| vec![operator.clone()]);
    all.iter().map(|part| (part["operand"].clone(), part["data"].clone())).collect()
}

/// Are both about the same program and place?
fn same(one: &Value, other: &Value) -> bool {
    parts(one) == parts(other)
}

/// One rule that blocks counts more than any that allow. So the one that says the opposite of this new one is switched off, and one that blocks more
/// than that stays, because it is about other things, too.
fn make_way(h: &Helper, folder: &str, own: &Own, new: &Value) -> Step {
    let wanted = parts(new);
    let mut stay = vec![];
    for file in files(h, folder) {
        let Some(rule) = own.read(&file).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) else { continue };
        if rule["action"] == "allow" || rule["enabled"] != true {
            continue;
        }
        let name = rule["name"].as_str().unwrap_or(&file).to_string();
        let mut about = parts(&rule["operator"]);
        if same(&rule["operator"], new) {
            h.say(format!("The rule {name} says the opposite, and is switched off."));
            edit(h, folder, &file, &mut |all| all["enabled"] = false.into())?;
            continue;
        }
        about.retain(|(what, _)| what != "true");
        if about.iter().all(|one| wanted.contains(one)) || wanted.iter().all(|one| about.contains(one)) {
            stay.push(name);
        }
    }
    if stay.is_empty() {
        return Ok(());
    }
    let names = String::from_utf8_lossy(&harmless(stay.join(", ").as_bytes())).into_owned();
    h.end(ended::PARTLY, format!("What blocks counts more than what allows, so these rules still keep the program from some or all places: {names}. Switch them off if that isn't wanted."))
}

fn add(h: &Helper, what: &str, program: &str, host: Option<&str>) -> Step {
    let sound = program.starts_with('/') && program.len() <= 1000 && !program.chars().any(char::is_control);
    if !sound || !h.pc.path(program).is_file() {
        return h.end(if sound { ended::MISSING } else { WRONG }, "There is no program with this path.");
    }
    // OpenSnitch sees where a link leads to, and for a script the program that runs it
    let real = std::fs::canonicalize(h.pc.path(program)).ok().and_then(|real| Some(h.pc.shown(&real).to_str()?.to_string()));
    let Some(real) = real.filter(|real| !real.chars().any(char::is_control)) else { return h.unsupported() };
    let mut start = [0; 2];
    if File::open(h.pc.path(&real)).and_then(|mut file| file.read_exact(&mut start)).is_ok() && start == *b"#!" {
        return h
            .end(ended::HELD, format!("{program} is a script. Another program runs it, and OpenSnitch only sees that one. Nothing has changed."));
    }
    if real != program {
        h.say(format!("{program} leads to {real}."));
    }
    let program = &real[..];
    let one = |what: &str, value: &str| json!({ "type": "simple", "operand": what, "data": value, "sensitive": false, "list": null });
    let program_is = one("process.path", program);
    let operator = match host {
        None => program_is,
        Some(host) => {
            let is = one(if host.parse::<std::net::IpAddr>().is_ok() { "dest.ip" } else { "dest.host" }, host);
            json!({ "type": "list", "operand": "list", "data": "", "sensitive": false, "list": [program_is, is] })
        }
    };
    let name = name(&[&[what, "always", program][..], &host.into_iter().collect::<Vec<_>>()].concat());
    let mut when = date(h.pc.now(), "%Y-%m-%dT%H:%M:%S%z");
    when.insert(when.len().saturating_sub(2), ':');
    let mut rule = json!({
        "created": when, "updated": when, "name": name, "description": "", "action": what, "duration": "always",
        "operator": operator, "enabled": true, "precedence": false, "nolog": false,
    });
    let folder = known_folder(h)?;
    let own = Own::found(&h.pc, &folder).or_else(|e| h.end(ended::FAILED, format!("{folder}: {}", reason(&e))))?;
    // the names of two programs can come out the same
    let is_free = |file: &String| {
        !own.has(file)
            || own
                .read(file)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .is_some_and(|other| same(&other["operator"], &rule["operator"]))
    };
    let Some(file) = std::iter::once(format!("{name}.json")).chain((2..100).map(|n| format!("{name}-{n}.json"))).find(is_free) else {
        return h.unsupported();
    };
    rule["name"] = file.trim_end_matches(".json").into();
    let path = format!("{folder}/{file}");
    h.spare(&[Path::new(&path)])?;
    let text = serde_json::to_string_pretty(&rule).expect("plain values") + "\n";
    let done = own.put(&file, 0o600, &text).and_then(|()| own.again(&file));
    done.or_else(|e| h.end(ended::FAILED, format!("{path}: {}", reason(&e))))?;
    h.say(format!("Written: {path}"));
    if what == "allow" { make_way(h, &folder, &own, &rule["operator"]) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    fn bench() -> Bench {
        let b = Bench::new();
        b.tells(&[PROGRAM]);
        b.program("systemctl", "[ \"$*\" = 'is-active --quiet opensnitch.service' ]");
        b.pc.put(
            SETTINGS,
            "{\"Server\": {\"Address\": \"unix:///tmp/osui.sock\"}, \"DefaultAction\": \"allow\", \"DefaultDuration\": \"once\", \"Other\": 1}",
        );
        b.pc.put("/etc/opensnitchd/rules/a b.json", "{\n\"name\": \"a b\",\n\"enabled\": true,\n\"x\": [1]}");
        b.pc.put("/etc/opensnitchd/rules/broken.json", "{");
        b.pc.put("/usr/bin/curl", "");
        b
    }

    fn word(text: &str) -> String {
        base64::encode(text.as_bytes())
    }

    #[test]
    fn what_is_shown() {
        let b = bench();
        assert_eq!(b.helper().act("look-snitch"), Ok(()));
        let want = "@@ state\nruns yes\nstarts no\naddress unix:///tmp/osui.sock\ndefault allow\nlasts once\n@@ rules\na b.json\t{\"name\":\"a b\",\"enabled\":true,\"x\":[1]}\n@@ damaged 1\n";
        assert_eq!(b.said(), want);
        // they are somewhere else
        b.pc.put(SETTINGS, "{\"Rules\": {\"Path\": \"/home/alex/rules/\"}}");
        assert_eq!(b.helper().act("look-snitch"), Ok(()));
        assert!(b.said().ends_with("@@ elsewhere\n/home/alex/rules\n"));
        assert_eq!(b.helper().act(&format!("snitch add allow {}", word("/usr/bin/curl"))), Err(ended::HELD));
        assert_eq!(b.helper().act(&format!("snitch rule {} off", word("a b.json"))), Err(ended::HELD));
    }

    #[test]
    fn rules_change() {
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act(&format!("snitch rule {} off", word("a b.json"))), Ok(()));
        let now: Value = serde_json::from_str(&b.pc.read("/etc/opensnitchd/rules/a b.json").unwrap()).unwrap();
        assert_eq!(now, json!({"name": "a b", "enabled": false, "x": [1]}));
        assert_eq!(h.act(&format!("snitch rule {} on", word("broken.json"))), Err(ended::DAMAGED));
        assert_eq!(h.act(&format!("snitch rule {} delete", word("a b.json"))), Ok(()));
        assert!(!b.pc.exists("/etc/opensnitchd/rules/a b.json"));
        assert_eq!(h.act(&format!("snitch rule {} delete", word("a b.json"))), Err(ended::MISSING));
        assert_eq!(h.act(&format!("snitch rule {} delete", word("../default-config.json"))), Err(ended::MISSING));
        assert_eq!(h.act("snitch default deny"), Ok(()));
        let now: Value = serde_json::from_str(&b.pc.read(SETTINGS).unwrap()).unwrap();
        assert_eq!((&now["DefaultAction"], &now["Other"]), (&json!("deny"), &json!(1)));
        assert_eq!(h.act("snitch default x"), Err(ended::MISSING));
    }

    #[test]
    fn what_the_program_really_is() {
        let b = bench();
        b.pc.put("/usr/bin/python3.14", "\x7fELF");
        b.link("/usr/bin/python3", "python3.14");
        b.pc.put("/usr/bin/script", "#!/usr/bin/python3\n");
        let mut h = b.helper();
        assert_eq!(h.act(&format!("snitch add deny {}", word("/usr/bin/python3"))), Ok(()));
        let rule: Value = serde_json::from_str(&b.pc.read("/etc/opensnitchd/rules/deny-always-usr-bin-python3-14.json").unwrap()).unwrap();
        assert_eq!(rule["operator"]["data"], "/usr/bin/python3.14");
        assert!(b.said().contains("/usr/bin/python3 leads to /usr/bin/python3.14."));
        assert_eq!(h.act(&format!("snitch add deny {}", word("/usr/bin/script"))), Err(ended::HELD));
        // the names of both would be the same
        b.pc.put("/usr/bin/python3-14", "");
        assert_eq!(h.act(&format!("snitch add deny {}", word("/usr/bin/python3-14"))), Ok(()));
        let rule: Value = serde_json::from_str(&b.pc.read("/etc/opensnitchd/rules/deny-always-usr-bin-python3-14-2.json").unwrap()).unwrap();
        assert_eq!((&rule["operator"]["data"], &rule["name"]), (&json!("/usr/bin/python3-14"), &json!("deny-always-usr-bin-python3-14-2")));
        assert_eq!(h.act(&format!("snitch add deny {}", word("/usr/bin/python3"))), Ok(()));
        assert!(!b.pc.exists("/etc/opensnitchd/rules/deny-always-usr-bin-python3-14-3.json"));
    }

    /// Until then it is blocked, whatever else says that it may go online.
    #[test]
    fn the_opposite_of_what_is_there() {
        let b = bench();
        let mut h = b.helper();
        let (curl, host) = (word("/usr/bin/curl"), word("example.org"));
        let on = |file: &str| {
            let rule: Value = serde_json::from_str(&b.pc.read(format!("/etc/opensnitchd/rules/{file}.json")).unwrap()).unwrap();
            rule["enabled"] == true
        };
        assert_eq!(h.act(&format!("snitch add deny {curl}")), Ok(()));
        b.said();
        assert_eq!(h.act(&format!("snitch add allow {curl} {host}")), Err(ended::PARTLY));
        assert!(b.said().contains("places: deny-always-usr-bin-curl. Switch"));
        assert!(on("deny-always-usr-bin-curl"), "it is about more than that");
        assert_eq!(h.act(&format!("snitch add allow {curl}")), Ok(()));
        assert!(b.said().contains("The rule deny-always-usr-bin-curl says the opposite, and is switched off.\n"));
        assert!(!on("deny-always-usr-bin-curl") && on("allow-always-usr-bin-curl"));
        // and back again
        assert_eq!(h.act(&format!("snitch add deny {curl}")), Ok(()));
        assert!(on("deny-always-usr-bin-curl"));
    }

    #[test]
    fn a_new_rule() {
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act(&format!("snitch add deny {} {}", word("/usr/bin/curl"), word("example.org"))), Ok(()));
        let rule: Value = serde_json::from_str(&b.pc.read("/etc/opensnitchd/rules/deny-always-usr-bin-curl-example-org.json").unwrap()).unwrap();
        assert_eq!((&rule["action"], &rule["duration"], &rule["operator"]["type"]), (&json!("deny"), &json!("always"), &json!("list")));
        assert_eq!(rule["operator"]["list"][1]["operand"], "dest.host");
        assert_eq!(rule["created"].as_str().unwrap().len(), "2026-12-31T21:00:00+00:00".len());
        // another rule blocks one place, and counts more
        assert_eq!(h.act(&format!("snitch add allow {}", word("/usr/bin/curl"))), Err(ended::PARTLY));
        assert!(b.said().contains("some or all places: deny-always-usr-bin-curl-example-org. Switch"));
        let rule: Value = serde_json::from_str(&b.pc.read("/etc/opensnitchd/rules/allow-always-usr-bin-curl.json").unwrap()).unwrap();
        assert_eq!((&rule["operator"]["operand"], &rule["operator"]["data"]), (&json!("process.path"), &json!("/usr/bin/curl")));
        assert_eq!(h.act(&format!("snitch add allow {}", word("/usr/bin/none"))), Err(ended::MISSING));
        assert_eq!(h.act(&format!("snitch add allow {} {}", word("/usr/bin/curl"), word("a b"))), Err(ended::MISSING));
    }
}
