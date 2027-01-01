// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! CrowdSec: whom it blocks, who writes that into the firewall, and what it watches. Its own command line does all of the work.

use std::collections::BTreeMap;

use crew_base::bans::{LIST, Range, is_part};
use crew_base::ended;
use crew_base::text::utc;
use serde_json::Value;

use crate::helper::{Helper, Step, WRONG};
use crate::look::harmless;

const INSTALLED: &str = "/etc/crowdsec/collections";
/// What there is to install, as it was fetched the last time.
const INDEX: [&str; 2] = ["/etc/crowdsec/hub/.index.json", "/var/lib/crowdsec/hub/.index.json"];
/// So many blocks are listed. Those of the list that all users of CrowdSec share aren't among them.
const MOST: usize = 500;
/// Seconds. Whoever writes the blocks into the firewall asks for new ones much more often than that.
const LONG_AGO: i64 = 900;

/// "3h59m59.110800668s" in seconds.
fn seconds(text: &str) -> Option<i64> {
    let (sign, text) = text.strip_prefix('-').map_or((1, text), |rest| (-1, rest));
    let (mut all, mut number) = (0.0, String::new());
    for c in text.chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            // "ms" and the like only count less than a second
            _ => {
                let unit = match c {
                    'd' => 86400.0,
                    'h' => 3600.0,
                    'm' if !text.ends_with("ms") => 60.0,
                    's' if !number.is_empty() => 1.0,
                    _ => 0.0,
                };
                all += std::mem::take(&mut number).parse::<f64>().unwrap_or(0.0) * unit;
            }
        }
    }
    number.is_empty().then_some(sign * all as i64)
}

fn word(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::String(text) => text.replace(['\t', '\n'], " "),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

impl Helper {
    /// One line of the answer, with its parts apart.
    pub fn row(&self, parts: &[&str]) {
        self.say(harmless(parts.join("\t").as_bytes()));
    }

    /// What cscli lists. None: it didn't answer, or not in this way.
    fn listed(&self, cmd: &[&str]) -> Option<Value> {
        let said = self.ask(&[&["cscli"], cmd, &["-o", "json"]].concat());
        if !said.worked() {
            return None;
        }
        serde_json::from_slice(&said.out).ok()
    }

    /// Is it new enough to have lists of addresses that are never blocked?
    fn has_lists(&self) -> Option<Vec<Value>> {
        match self.listed(&["allowlists", "list"])? {
            Value::Array(all) => Some(all),
            Value::Null => Some(vec![]),
            _ => None,
        }
    }

    /// Those that carry out what CrowdSec decides, each with the seconds since it asked the last time. None: it never did. Each has a key in this
    /// answer, which stays here.
    fn bouncers(&self) -> Option<Vec<(String, String, Option<i64>)>> {
        let all = self.listed(&["bouncers", "list"])?;
        let ago = |one: &Value| utc(&word(one, "last_pull")).filter(|at| *at > 0.0).map(|at| (self.pc.now() - at).max(0.0) as i64);
        let read = |one: &Value| (word(one, "name"), word(one, "type"), ago(one));
        Some(all.as_array().into_iter().flatten().filter(|one| one["revoked"] != true).map(read).collect())
    }

    /// The addresses and networks that are blocked and have something of this one in them. None: it doesn't answer.
    fn decided(&self, range: &Range) -> Option<Vec<Range>> {
        let [how, address] = about(range);
        let mut alerts = vec![self.listed(&["decisions", "list", &how, &address])?];
        if !range.is_one() {
            // the first answer only has those around it
            alerts.push(self.listed(&["decisions", "list", &how, &address, "--contained"])?);
        }
        let alerts = alerts.iter().flat_map(|answer| answer.as_array().into_iter().flatten());
        let lines = alerts.flat_map(|alert| alert["decisions"].as_array().into_iter().flatten());
        let mut all: Vec<Range> =
            lines.filter(|one| !is_over(one)).filter_map(|one| Range::of(&word(one, "value"))).filter(|one| one.meets(range)).collect();
        all.sort_unstable();
        all.dedup();
        Some(all)
    }

    fn never_in_list(&self) -> Vec<String> {
        let list = self.listed(&["allowlists", "inspect", LIST]).unwrap_or_default();
        list["items"].as_array().into_iter().flatten().map(|item| word(item, "value")).collect()
    }
}

/// They are listed until all of an attack are.
fn is_over(decision: &Value) -> bool {
    seconds(&word(decision, "duration")).is_some_and(|left| left <= 0)
}

/// What can be watched, with a sentence about each.
fn known(h: &Helper) -> BTreeMap<String, String> {
    let index = INDEX.iter().find_map(|file| serde_json::from_str::<Value>(&h.pc.read(file)?).ok()).unwrap_or_default();
    let all = index["collections"].as_object().into_iter().flatten();
    all.filter(|(name, _)| is_part(name)).map(|(name, about)| (name.clone(), word(about, "description"))).collect()
}

/// Those are links to where they were fetched to, below the name of whoever made them.
fn installed(h: &Helper) -> Vec<String> {
    let name = |file: std::path::PathBuf| {
        let file = std::fs::read_link(&file).unwrap_or(file);
        let maker = file.parent()?.file_name()?.to_str()?;
        Some(format!("{maker}/{}", file.file_stem()?.to_str()?)).filter(|name| is_part(name))
    };
    let mut all: Vec<String> = h.pc.list(INSTALLED).into_iter().filter_map(name).collect();
    all.sort();
    all
}

pub fn look(h: &Helper) {
    h.say("@@ crowdsec");
    if !h.systemd_says("is-active", "crowdsec.service") {
        h.say("@@ crowdsec-off");
    }
    match h.listed(&["decisions", "list", "-l", &MOST.to_string()]) {
        None => h.say("@@ crowdsec-silent"),
        Some(alerts) => {
            if alerts.as_array().is_some_and(|all| all.len() >= MOST) {
                h.say("@@ cut");
            }
            h.say("@@ blocked");
            for alert in alerts.as_array().into_iter().flatten() {
                for one in alert["decisions"].as_array().into_iter().flatten().filter(|one| one["simulated"] != true && !is_over(one)) {
                    let left = seconds(&word(one, "duration")).map(|left| left.to_string()).unwrap_or_default();
                    let from = &alert["source"];
                    let parts = [
                        &word(one, "id"),
                        &word(one, "value"),
                        &left,
                        &word(one, "origin"),
                        &word(one, "scenario"),
                        &word(one, "type"),
                        &word(from, "cn"),
                        &word(from, "as_name"),
                    ];
                    h.row(&parts.map(String::as_str));
                }
            }
        }
    }
    if let Some(bouncers) = h.bouncers() {
        h.say("@@ bouncers");
        bouncers.iter().for_each(|(name, kind, ago)| h.row(&[name, kind, &ago.map(|ago| ago.to_string()).unwrap_or_default()]));
    }
    let (known, installed) = (known(h), installed(h));
    h.say("@@ watched");
    for name in &installed {
        h.row(&[name, known.get(name).map_or("", String::as_str)]);
    }
    h.say("@@ more");
    known.iter().filter(|(name, _)| !installed.contains(name)).for_each(|(name, about)| h.row(&[name, about]));
    if let Some(lists) = h.has_lists() {
        h.say("@@ lists");
        if lists.iter().any(|list| list["name"] == LIST) {
            h.never_in_list().iter().for_each(|address| h.row(&[address]));
        }
    }
}

/// The words with which cscli is told about an address or a network.
fn about(range: &Range) -> [String; 2] {
    [if range.is_one() { "--ip" } else { "--range" }.into(), range.to_string()]
}

pub fn block(h: &Helper, range: &Range, seconds: u64) -> Step {
    if h.has_lists().is_some()
        && let Some(one) = h.never_in_list().iter().filter_map(|one| Range::of(one)).find(|one| one.meets(range))
    {
        return h.end(WRONG, format!("Refused: {one} is on the list of addresses that are never blocked."));
    }
    let ([how, address], lasts) = (about(range), format!("{seconds}s"));
    h.step(&["cscli", "decisions", "add", &how, &address, "--duration", &lasts, "--type", "ban", "--reason", "blocked by hand"])?;
    let mut awake = h.bouncers().unwrap_or_default();
    awake.retain(|(_, _, ago)| ago.is_some_and(|ago| ago < LONG_AGO));
    if awake.iter().any(|(name, kind, _)| kind.contains("firewall") || name.contains("firewall")) {
        h.say(format!("{range} is blocked within a few seconds."));
        return Ok(());
    }
    // the one of a web server turns such a visitor away from the websites, and from nothing else
    if !awake.is_empty() {
        let names = awake.iter().map(|(name, ..)| name.as_str()).collect::<Vec<_>>().join(", ");
        let text = format!("Only {names} keeps the address away, from what it looks after. Nothing writes the block into the firewall of this PC.");
        return h.end(ended::PARTLY, text);
    }
    h.end(ended::PARTLY, "CrowdSec knows that the address should be blocked, but no program asks for that now and writes it into the firewall.")
}

pub fn free(h: &Helper, range: &Range) -> Step {
    let ([how, address], before) = (about(range), h.decided(range).unwrap_or_default());
    h.step(&["cscli", "decisions", "delete", &how, &address])?;
    let Some(after) = h.decided(range) else {
        return h.end(ended::PARTLY, format!("CrowdSec doesn't say what it blocks now, so it isn't known if {range} is free."));
    };
    if !after.is_empty() {
        let all = after.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
        return h.end(ended::PARTLY, format!("CrowdSec still blocks {all}, so not all of {range} is free."));
    }
    for one in before.iter().filter(|one| *one != range) {
        h.say(format!("{one} isn't blocked any more, either: it has addresses of {range} in it."));
    }
    h.say(format!("CrowdSec doesn't block {range} any more. The firewall follows within a few seconds."));
    Ok(())
}

/// For what isn't an address, such as a whole country.
pub fn free_by_number(h: &Helper, number: &str) -> Step {
    h.step(&["cscli", "decisions", "delete", "--id", number])
}

pub fn never(h: &Helper, range: &Range, on: bool) -> Step {
    let Some(lists) = h.has_lists() else {
        return h.end(ended::MISSING, "This CrowdSec is too old for a list of addresses that are never blocked, or it doesn't run.");
    };
    let address = range.to_string();
    if !on {
        return h.step(&["cscli", "allowlists", "remove", LIST, &address]);
    }
    if !lists.iter().any(|list| list["name"] == LIST) {
        h.step(&["cscli", "allowlists", "create", LIST, "--description", "Never blocked, set in Tux Crew"])?;
    }
    h.step(&["cscli", "allowlists", "add", LIST, &address])?;
    free(h, range)
}

pub fn watch(h: &Helper, name: &str, on: bool) -> Step {
    if !is_part(name) || (on && !known(h).contains_key(name)) || (!on && !installed(h).iter().any(|one| one == name)) {
        return h.end(WRONG, "Refused: CrowdSec has no such collection.");
    }
    h.step(&["cscli", "collections", if on { "install" } else { "remove" }, name])?;
    if h.systemd_says("is-active", "crowdsec.service") {
        h.step(&["systemctl", "reload", "crowdsec.service"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    /// decisions: what it lists before something was deleted, and after that.
    fn bench(before: &str, after: &str, last_pull: &str) -> Bench {
        let b = Bench::new();
        b.pc.put("/run/systemd/system/x", "");
        b.program("systemctl", "[ \"$1\" = is-active ]");
        let gone = b.pc.path("/gone");
        let script = format!(
            "case \"$*\" in
'decisions list'*) if [ -e {0} ]; then echo '{after}'; else echo '{before}'; fi;;
'bouncers list'*) echo '[{{\"name\":\"firewall\",\"type\":\"crowdsec-firewall-bouncer\",\"last_pull\":\"{last_pull}\",\"revoked\":false,\"api_key\":\"abc\"}}]';;
'allowlists list'*) echo '[{{\"name\":\"tux-crew\"}}]';;
'allowlists inspect'*) echo '{{\"items\":[{{\"value\":\"192.0.2.0/24\"}}]}}';;
'decisions delete'*) : > {0};;
*) echo \"RAN $*\";; esac",
            gone.display()
        );
        b.program("cscli", &script);
        b
    }

    fn alert(all: &[(&str, &str)]) -> String {
        let one = |(value, left): &(&str, &str)| {
            format!(r#"{{"id":7,"value":"{value}","duration":"{left}","origin":"cscli","scenario":"x","type":"ban"}}"#)
        };
        format!(r#"[{{"source":{{"cn":"DE","as_name":"Example"}},"decisions":[{}]}}]"#, all.iter().map(one).collect::<Vec<_>>().join(","))
    }

    #[test]
    fn whom_it_blocks() {
        let b = bench(&alert(&[("203.0.113.80", "3h"), ("203.0.113.81", "-5m3s")]), "null", "2026-07-15T14:34:56Z");
        b.helper().act("look-bans").unwrap();
        let said = b.said();
        assert!(
            said.contains("\n@@ blocked\n7\t203.0.113.80\t10800\tcscli\tx\tban\tDE\tExample\n@@ bouncers\nfirewall\tcrowdsec-firewall-bouncer\t"),
            "{said}"
        );
        assert!(said.ends_with("@@ lists\n192.0.2.0/24\n") && !said.contains("abc"), "{said}");
    }

    #[test]
    fn who_carries_it_out() {
        let act = "bans crowdsec block 203.0.113.80 3600";
        for (last_pull, end) in [("2999-01-01T00:00:00Z", Ok(())), ("2026-07-15T14:34:56Z", Err(ended::PARTLY)), ("", Err(ended::PARTLY))] {
            let b = bench("null", "null", last_pull);
            assert_eq!(b.helper().act(act), end, "{last_pull}");
            assert!(b.said().contains("RAN decisions add --ip 203.0.113.80 --duration 3600s"));
        }
        let b = bench("null", "null", "");
        assert_eq!(b.helper().act("bans crowdsec block 192.0.2.8 3600"), Err(WRONG), "it is on the list of those that are never blocked");
    }

    #[test]
    fn a_network_around_it() {
        let both = alert(&[("203.0.113.80", "3h"), ("203.0.113.0/24", "3h")]);
        let b = bench(&both, "null", "");
        assert_eq!(b.helper().act("bans crowdsec free 203.0.113.80"), Ok(()));
        assert!(b.said().contains("203.0.113.0/24 isn't blocked any more, either"));
        let b = bench(&both, &alert(&[("203.0.113.0/24", "3h")]), "");
        assert_eq!(b.helper().act("bans crowdsec free 203.0.113.80"), Err(ended::PARTLY));
        assert!(b.said().ends_with("CrowdSec still blocks 203.0.113.0/24, so not all of 203.0.113.80 is free.\n"));
    }

    /// cscli only lists those around a network, unless it is asked for those in it.
    #[test]
    fn what_is_in_a_network() {
        let b = bench("null", "null", "");
        b.program(
            "cscli",
            &format!(
                "case \"$*\" in *--contained*) echo '{}';; 'decisions list'*) echo null;; *) echo \"RAN $*\";; esac",
                alert(&[("203.0.113.80", "3h")])
            ),
        );
        assert_eq!(b.helper().act("bans crowdsec free 203.0.113.0/24"), Err(ended::PARTLY));
        assert!(b.said().ends_with("CrowdSec still blocks 203.0.113.80, so not all of 203.0.113.0/24 is free.\n"));
        b.program("cscli", "case \"$*\" in 'decisions list'*) exit 1;; *) echo \"RAN $*\";; esac");
        assert_eq!(b.helper().act("bans crowdsec free 203.0.113.7"), Err(ended::PARTLY));
        assert!(b.said().ends_with("so it isn't known if 203.0.113.7 is free.\n"));
    }

    #[test]
    fn only_a_web_server_asks() {
        let b = bench("null", "null", "");
        b.program(
            "cscli",
            "case \"$*\" in 'bouncers list'*) echo '[{\"name\":\"web\",\"type\":\"crowdsec-nginx-bouncer\",\"last_pull\":\"2999-01-01T00:00:00Z\"}]';; *list*) echo null;; esac",
        );
        assert_eq!(b.helper().act("bans crowdsec block 203.0.113.80 3600"), Err(ended::PARTLY));
        assert!(b.said().contains("Only web keeps the address away"));
    }

    #[test]
    fn how_long_it_lasts() {
        for (text, left) in
            [("3h59m59.110800668s", 14399), ("29m59.1s", 1799), ("12.5s", 12), ("-1m2s", -62), ("9d1h0m0s", 781200), ("850ms", 0), ("", 0)]
        {
            assert_eq!(seconds(text), Some(left), "{text}");
        }
        assert_eq!(seconds("4"), None);
    }
}
