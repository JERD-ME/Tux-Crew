// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The power profile, such as "balanced" or "latency-performance": which ones this PC has, which is in use, and a step for each to switch to it.
//!
//! Two programs do this. TuneD (Fedora and its relatives, and wherever somebody installed it) brings dozens of profiles, and more can be added.
//! power-profiles-daemon, which most desktops use elsewhere, has two or three. Where both answer, TuneD is asked: it holds the real setting then.

use std::sync::LazyLock;

use regex::Regex;

use crate::odd;
use crate::pc::Pc;
use crate::step::{Fix, job};
use crate::tr;

/// What TuneD's profiles for normal PCs are called. The others are for servers, virtual machines and special hardware.
const USUAL: [&str; 14] = [
    "balanced",
    "balanced-battery",
    "powersave",
    "desktop",
    "desktop-powersave",
    "throughput-performance",
    "latency-performance",
    "accelerator-performance",
    "network-latency",
    "network-throughput",
    "laptop-ac-powersave",
    "laptop-battery-powersave",
    "intel-best_performance_mode",
    "intel-best_power_efficiency_mode",
];
/// Those of power-profiles-daemon.
const SMALL: [&str; 3] = ["power-saver", "balanced", "performance"];

#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub name: String,
    pub about: String,
    /// Made for a normal PC.
    pub usual: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Tuned,
    Daemon,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Power {
    pub tool: Tool,
    /// The name of the one in use.
    pub now: String,
    pub profiles: Vec<Profile>,
}

/// Nothing, if no such program is there or none answers.
pub fn look(pc: &Pc) -> Option<Power> {
    let tuned = pc.have("tuned-adm").then(|| from_tuned(pc)).flatten();
    tuned.or_else(|| pc.have("powerprofilesctl").then(|| from_daemon(pc)).flatten())
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-".contains(c))
}

fn from_tuned(pc: &Pc) -> Option<Power> {
    // behind a name of 28 letters and more there is no blank
    static ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^- (?:(\S+)[ \t]+- (.*)|(\S+)- (.*)|(\S+)[ \t]*)$").expect("a pattern"));
    let known = |out: &str| {
        ["- ", "Available profiles", "No current active", "Current active", "Cannot talk", "It seems"]
            .iter()
            .any(|start| out.lines().any(|l| l.starts_with(start)))
    };
    let out = odd::ask(pc, &["POWER", "CHECK-UP"], 15.0, &["tuned-adm", "list"], |out| known(out).then(|| out.to_string()))?;
    // without this line its service is off: then it only knows what would be used
    let now = out.lines().filter_map(|line| line.strip_prefix("Current active profile: ")).find(|name| !name.starts_with(char::is_whitespace))?;
    let now = now.trim_end();
    let mut profiles: Vec<Profile> = vec![];
    for m in out.lines().filter_map(|line| ROW.captures(line)) {
        let part = |a: usize, b: usize| m.get(a).or_else(|| m.get(b)).map_or("", |found| found.as_str());
        let name = m.get(5).map_or_else(|| part(1, 3), |found| found.as_str());
        if is_name(name) {
            profiles.push(Profile { name: name.into(), about: part(2, 4).trim().into(), usual: USUAL.contains(&name) });
        }
    }
    if !profiles.iter().any(|p| p.name == now) {
        profiles.push(Profile { name: now.into(), about: String::new(), usual: true }); // several at once, which TuneD mixes
    }
    let place = |p: &Profile| USUAL.iter().position(|name| *name == p.name);
    profiles.sort_by_cached_key(|p| (p.name != now || place(p).is_some(), place(p).unwrap_or(USUAL.len()), p.name.clone()));
    Some(Power { tool: Tool::Tuned, now: now.into(), profiles })
}

fn from_daemon(pc: &Pc) -> Option<Power> {
    // the first line has lost its blanks. What belongs to a profile begins with four
    static ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([* ]?) ?([a-z][a-z-]*):\s*$").expect("a pattern"));
    let read = |out: &str| {
        let rows = out.lines().filter_map(|line| ROW.captures(line)).map(|m| (&m[1] == "*", m[2].to_string())).collect::<Vec<_>>();
        rows.iter().any(|(used, _)| *used).then_some(rows)
    };
    let rows: Vec<(bool, String)> = odd::ask(pc, &["POWER", "CHECK-UP"], 15.0, &["powerprofilesctl", "list"], read)?;
    let now = rows.iter().find(|(used, _)| *used)?.1.clone();
    let about = |name: &str| match name {
        "power-saver" => tr!("Uses less power and is quieter, but slower"),
        "balanced" => tr!("The usual setting: fast when something needs it, frugal when not"),
        "performance" => tr!("Feels snappier, but uses more power and runs warmer"),
        _ => String::new(),
    };
    let mut profiles: Vec<Profile> = rows.into_iter().map(|(_, name)| Profile { about: about(&name), name, usual: true }).collect();
    profiles.sort_by_key(|p| SMALL.iter().position(|name| *name == p.name)); // unknown ones first
    Some(Power { tool: Tool::Daemon, now, profiles })
}

fn switch(tool: Tool, name: &str) -> Fix {
    let id = format!("power-profile {name}");
    let title = tr!("Switch the power profile to {profile}", profile = name);
    if tool == Tool::Tuned {
        return Fix::admin(id, title, "");
    }
    let name = name.to_string();
    let act = move |pc: &Pc, emit: &mut dyn crate::pc::Emit| {
        if pc.stream(&["powerprofilesctl", "set", &name], emit) != 0 {
            return 1;
        }
        emit.line(&tr!("In use now: {profile}", profile = pc.run_for(15.0, ["powerprofilesctl", "get"]).1));
        0
    };
    Fix::own(id, title, "", job(act))
}

/// One step with a list to choose from. Its options are steps themselves, one for each profile. None: there is nothing to choose.
pub fn step(power: &Power) -> Option<Fix> {
    if power.profiles.len() < 2 {
        return None;
    }
    let option = |p: &Profile| Fix {
        note: p.about.clone(),
        confirm: if p.usual || p.name == power.now {
            String::new()
        } else {
            tr!(
                "“{profile}” isn't one of the usual profiles for a normal PC. Those for servers and special hardware can change a lot more than \
                 the speed, such as the start options of the system. Going back to another profile takes that back.",
                profile = p.name
            )
        },
        ..switch(power.tool, &p.name)
    };
    let now = power.profiles.iter().position(|p| p.name == power.now)?;
    Some(Fix { options: power.profiles.iter().map(option).collect(), now, ..Fix::admin("power-profile", tr!("Switch the power profile"), "") })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cleanup::made_up::act;
    use std::path::Path;

    pub const TUNED: &str = "Available profiles:
- balanced                    - General non-specialized TuneD profile
- desktop                     - Optimize for the desktop use-case
- latency-performance         - Optimize for deterministic performance at the cost of increased power consumption
- my-own
- postgresql                  - Optimize for PostgreSQL server
- realtime                    - Optimize for realtime workloads
Current active profile: balanced
";
    const DAEMON: &str = "  performance:
    CpuDriver:\tamd_pstate
    Degraded:   no

* balanced:
    CpuDriver:\tamd_pstate

  power-saver:
    CpuDriver:\tamd_pstate
";

    fn asked(answers: &[(&str, i32, &str)]) -> Option<Power> {
        let folder = tempfile::tempdir().unwrap();
        let answers: Vec<_> = answers.iter().map(|(program, code, out)| (*program, *code, out.trim())).collect();
        look(&Pc::pretend(folder.path()).programs(&answers))
    }
    fn tuned(out: &str) -> Option<Power> {
        asked(&[("tuned-adm", 0, out)])
    }
    fn names(power: &Power) -> Vec<&str> {
        power.profiles.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn of_tuned() {
        let found = tuned(TUNED).unwrap();
        assert_eq!((found.tool, &found.now[..]), (Tool::Tuned, "balanced"));
        assert_eq!(names(&found), ["balanced", "desktop", "latency-performance", "my-own", "postgresql", "realtime"]); // the ones for a desktop first
        assert_eq!(found.profiles[2].about, "Optimize for deterministic performance at the cost of increased power consumption");
        assert_eq!(found.profiles[3].about, "");
        assert_eq!(found.profiles.iter().map(|p| p.usual).collect::<Vec<_>>(), [true, true, true, false, false, false]);
    }

    #[test]
    fn tuned_that_does_not_run() {
        let active = "Current active profile: balanced";
        let preset = "It seems that tuned daemon is not running, preset profile is not activated.\nPreset profile: balanced";
        for out in ["".into(), TUNED.replace(active, preset), TUNED.replace(active, "No current active profile.")] {
            assert_eq!(tuned(&out), None, "{out}");
        }
    }

    /// TuneD can mix several. Then none of the list is the one in use, and the mixture can be chosen again.
    #[test]
    fn two_at_once() {
        let found = tuned(&TUNED.replace("profile: balanced", "profile: balanced my-own")).unwrap();
        assert_eq!((&found.now[..], names(&found)[0], found.profiles.len()), ("balanced my-own", "balanced my-own", 7));
        assert_eq!(step(&found).unwrap().now, 0);
    }

    #[test]
    fn odd_names_are_left_out() {
        let found = tuned(&TUNED.replace("- my-own", "- --help\n- a$(id)\n- ../x\n- ok_1.2+b")).unwrap();
        let unusual: Vec<_> = found.profiles.iter().filter(|p| !p.usual).map(|p| &p.name[..]).collect();
        assert_eq!(unusual, ["ok_1.2+b", "postgresql", "realtime"]);
    }

    /// TuneD fills names up to 30 letters with blanks. After a longer one there is none.
    #[test]
    fn long_names() {
        let more = "- intel-best_power_efficiency_mode- Intel epp 70 TuneD profile\n- my-own-and-very-very-long-name-1\n\
                    - my-own-and-very-very-long-name-2- a - b\n- x                           - \n";
        let found = tuned(&TUNED.replace("- my-own\n", more)).unwrap();
        let about = |name: &str| &found.profiles.iter().find(|p| p.name == name).unwrap().about[..];
        assert_eq!(about("intel-best_power_efficiency_mode"), "Intel epp 70 TuneD profile");
        assert_eq!([about("my-own-and-very-very-long-name-1"), about("my-own-and-very-very-long-name-2"), about("x")], ["", "a - b", ""]);
        assert_eq!(found.profiles.len(), 9);
    }

    #[test]
    fn of_the_other_tool() {
        let found = asked(&[("powerprofilesctl", 0, DAEMON)]).unwrap();
        assert_eq!((found.tool, &found.now[..], names(&found)), (Tool::Daemon, "balanced", SMALL.to_vec()));
        assert!(found.profiles.iter().all(|p| !p.about.is_empty()));
        assert_eq!(asked(&[("powerprofilesctl", 0, DAEMON), ("tuned-adm", 0, TUNED)]).unwrap().profiles.len(), 6); // which offers more
        // the blanks at the beginning are lost, and the first line begins with two
        let first = DAEMON.replace("* balanced", "  balanced").replace("  performance", "* performance");
        assert_eq!(asked(&[("powerprofilesctl", 0, &first)]).unwrap().now, "performance");
        let two = "  balanced:\n    PlatformDriver:\tplaceholder\n\n* power-saver:\n    PlatformDriver:\tplaceholder\n";
        let found = asked(&[("powerprofilesctl", 0, two)]).unwrap();
        assert_eq!((&found.now[..], names(&found)), ("power-saver", vec!["power-saver", "balanced"]));
    }

    #[test]
    fn a_tool_that_fails() {
        for (code, out) in [(1, ""), (1, "Traceback (most recent call last):\n  File x\nGLib.Error: nope:"), (1, DAEMON), (0, "  performance:\n")] {
            assert_eq!(asked(&[("powerprofilesctl", code, out)]), None);
        }
        assert_eq!(asked(&[]), None);
    }

    #[test]
    fn one_step_for_each_profile() {
        let fix = step(&tuned(TUNED).unwrap()).unwrap();
        assert_eq!((&fix.id[..], fix.now), ("power-profile", 0));
        let ids: Vec<_> = fix.options.iter().map(|o| o.id.strip_prefix("power-profile ").unwrap()).collect();
        assert_eq!(ids, ["balanced", "desktop", "latency-performance", "my-own", "postgresql", "realtime"]);
        assert!(fix.options.iter().all(|o| o.root) && fix.options[2].title.contains("latency-performance"));
        // not made for a desktop
        assert_eq!(fix.options.iter().map(|o| !o.confirm.is_empty()).collect::<Vec<_>>(), [false, false, false, true, true, true]);
        assert!(step(&tuned("Available profiles:\n- balanced\nCurrent active profile: balanced\n").unwrap()).is_none()); // nothing to choose
    }

    #[test]
    fn without_the_password() {
        let fix = step(&asked(&[("powerprofilesctl", 0, DAEMON)]).unwrap()).unwrap();
        assert!(fix.options.iter().all(|o| !o.root));
        let folder = tempfile::tempdir().unwrap();
        let pc = |code: i32, said: &'static str| {
            Pc::pretend(Path::new(folder.path()))
                .programs(&[("powerprofilesctl set performance", code, said), ("powerprofilesctl get", 0, "performance")])
        };
        assert_eq!(act(&pc(0, ""), &fix.options[2]), (0, vec!["In use now: performance".to_string()]));
        assert_eq!(act(&pc(1, "Not allowed"), &fix.options[2]), (1, vec!["Not allowed".to_string()]));
    }
}
