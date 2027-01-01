// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What OpenSnitch lets go online. Its rules are only for root, so they come from the admin helper.

mod hpack;
mod http;
pub mod serve;
mod wire;

pub use crew_base::snitch::{ACTION, LOOK, PROGRAM, SETTINGS, UNITS, is_host};

use serde_json::Value;

use crate::accounts::sections;
use crate::pc::Pc;
use crate::{tr, trn};

/// One condition of a rule: what is compared, and with what.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub what: String,
    /// simple, regexp, network, lists or range.
    pub how: String,
    pub value: String,
}

impl Match {
    fn say(&self) -> String {
        let value = &self.value;
        match self.what.as_str() {
            "true" => tr!("every connection"),
            "process.path" => value.clone(),
            "process.command" => tr!("the command {command}", command = value),
            "process.parent.path" => tr!("what {program} starts", program = value),
            "dest.host" => tr!("to {host}", host = value),
            "dest.ip" | "dest.network" => tr!("to the address {address}", address = value),
            "dest.port" => tr!("to port {port}", port = value),
            "user.id" | "user.name" => tr!("by the user {user}", user = value),
            other => format!("{other} {value}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rule {
    pub file: String,
    pub name: String,
    pub note: String,
    pub allows: bool,
    pub on: bool,
    /// It counts before all others.
    pub first: bool,
    /// always, until restart, or a time such as 5m.
    pub lasts: String,
    pub matches: Vec<Match>,
}

impl Rule {
    fn of(file: &str, rule: &Value) -> Rule {
        let text = |name: &str| rule[name].as_str().unwrap_or_default().to_string();
        let one = |op: &Value| {
            let text = |name: &str| op[name].as_str().unwrap_or_default().to_string();
            Match { what: text("operand"), how: text("type"), value: text("data") }
        };
        let op = &rule["operator"];
        let all =
            if op["type"] == "list" { op["list"].as_array().map(|all| all.iter().map(one).collect()).unwrap_or_default() } else { vec![one(op)] };
        Rule {
            file: file.into(),
            name: text("name"),
            note: text("description"),
            allows: rule["action"] == "allow",
            on: rule["enabled"] == true,
            first: rule["precedence"] == true,
            lasts: text("duration"),
            matches: all,
        }
    }

    /// The program that it is about, if it is about one.
    pub fn program(&self) -> Option<&str> {
        self.matches.iter().find(|one| one.what == "process.path" && one.how == "simple").map(|one| one.value.as_str())
    }

    /// What it is about, for people to read.
    pub fn about(&self) -> String {
        self.matches.iter().map(Match::say).collect::<Vec<_>>().join(", ")
    }

    /// The same without the program.
    pub fn places(&self) -> String {
        let all: Vec<String> = self.matches.iter().filter(|one| Some(one.value.as_str()) != self.program()).map(Match::say).collect();
        if all.is_empty() { tr!("everywhere") } else { all.join(", ") }
    }

    pub fn is_always(&self) -> bool {
        self.lasts == "always"
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub runs: bool,
    pub starts: bool,
    /// Where its service looks for a window that answers its questions.
    pub address: String,
    /// What happens to what nobody has answered.
    pub allows: bool,
    pub rules: Vec<Rule>,
    /// The folder with the rules, if it isn't one of the system's. This app leaves it alone.
    pub elsewhere: Option<String>,
    /// The rules can't be read.
    pub unreadable: bool,
    /// So many rules are damaged.
    pub damaged: usize,
    /// So many more aren't shown.
    pub more: usize,
}

impl Look {
    /// What isn't in the list of the rules, and why.
    pub fn gaps(&self) -> String {
        let mut all = vec![];
        if let Some(path) = &self.elsewhere {
            all.push(tr!("OpenSnitch keeps its rules in {path}. This app only shows and changes those in /etc.", path));
        }
        if self.unreadable {
            all.push(tr!("Its rules can't be read."));
        }
        if self.damaged > 0 {
            all.push(trn!("{n} rule is damaged and doesn't count.", "{n} rules are damaged and don't count.", self.damaged));
        }
        if self.more > 0 {
            all.push(trn!("{n} rule more isn't shown.", "{n} rules more aren't shown.", self.more));
        }
        all.join(" ")
    }
}

pub fn any(pc: &Pc) -> bool {
    pc.have(PROGRAM)
}

pub fn read<S: AsRef<str>>(lines: &[S]) -> Look {
    let mut look = Look::default();
    for (name, body) in sections(lines) {
        let (name, about) = name.split_once(' ').unwrap_or((name, ""));
        match name {
            "elsewhere" => look.elsewhere = body.first().map(|path| path.to_string()),
            "unreadable" => look.unreadable = true,
            "damaged" => look.damaged = about.parse().unwrap_or(0),
            "more" => look.more = about.parse().unwrap_or(0),
            "state" => {
                look.runs = body.contains(&"runs yes");
                look.starts = body.contains(&"starts yes");
                look.allows = body.contains(&"default allow");
                look.address = body.iter().find_map(|line| line.strip_prefix("address ")).unwrap_or_default().into();
            }
            "rules" => {
                let rules = body.iter().filter_map(|line| line.split_once('\t'));
                look.rules = rules.filter_map(|(file, rule)| Some(Rule::of(file, &serde_json::from_str(rule).ok()?))).collect();
            }
            _ => {}
        }
    }
    look
}

/// How many rules allow and how many refuse something.
pub fn count(rules: &[Rule]) -> String {
    let refused = rules.iter().filter(|rule| rule.on && !rule.allows).count();
    let count = trn!("{n} rule", "{n} rules", rules.len());
    if refused == 0 { count } else { format!("{count}, {}", trn!("{n} of them blocks", "{n} of them block", refused)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_left_out() {
        let look = read(&["@@ state", "runs yes", "@@ elsewhere", "/home/alex/rules"]);
        assert!(look.gaps().contains("/home/alex/rules") && look.runs);
        let look = read(&["@@ rules", "@@ damaged 2", "@@ more 7", "@@ unreadable"]);
        assert_eq!((look.damaged, look.more, look.unreadable), (2, 7, true));
        assert!(look.gaps().contains("2 rules are damaged") && look.gaps().contains("7 rules more"));
        assert_eq!(read(&["@@ rules"]).gaps(), "");
    }

    #[test]
    fn rules() {
        let said = [
            "@@ state",
            "runs yes",
            "starts yes",
            "address unix:///tmp/osui.sock",
            "default allow",
            "@@ rules",
            "a.json\t{\"name\":\"a\",\"action\":\"deny\",\"duration\":\"always\",\"enabled\":true,\"operator\":{\"type\":\"list\",\"operand\":\"list\",\"list\":[{\"type\":\"simple\",\"operand\":\"process.path\",\"data\":\"/usr/bin/curl\"},{\"type\":\"simple\",\"operand\":\"dest.host\",\"data\":\"example.org\"}]}}",
            "b.json\t{\"name\":\"b\",\"action\":\"allow\",\"duration\":\"always\",\"enabled\":false,\"operator\":{\"type\":\"simple\",\"operand\":\"true\",\"data\":\"\"}}",
            "c.json\t{",
        ];
        let look = read(&said);
        assert!(look.runs && look.starts && look.allows && look.address == "unix:///tmp/osui.sock" && look.rules.len() == 2);
        let [one, two] = &look.rules[..] else { panic!() };
        assert_eq!((one.about().as_str(), one.program(), one.allows, one.on), ("/usr/bin/curl, to example.org", Some("/usr/bin/curl"), false, true));
        assert_eq!((one.places().as_str(), two.places().as_str()), ("to example.org", "every connection"));
        assert_eq!((two.about().as_str(), two.program(), two.allows, two.on), ("every connection", None, true, false));
        assert_eq!(count(&look.rules), "2 rules, 1 of them blocks");
    }
}
