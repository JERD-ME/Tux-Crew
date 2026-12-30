// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Where power goes: how the processor is driven, TLP and thermald, what keeps the PC awake, and what powertop measured.

use serde_json::Value;

use crate::odd;
use crate::pc::Pc;
use crate::system::has_systemd;
use crate::tr;

/// How the kernel drives the processor: its driver, the governor, and what it prefers.
pub fn processor(pc: &Pc) -> Option<String> {
    let says = |file: &str| pc.word(format!("/sys/devices/system/cpu/cpu0/cpufreq/{file}"));
    let all = [says("scaling_driver"), says("scaling_governor"), says("energy_performance_preference")];
    let all: Vec<&str> = all.iter().map(String::as_str).filter(|word| !word.is_empty()).collect();
    (!all.is_empty()).then(|| all.join(", "))
}

/// Does this battery let somebody say where charging stops? The number it has now.
pub fn limit(pc: &Pc, battery: &str) -> Option<u32> {
    pc.word(format!("/sys/class/power_supply/{battery}/charge_control_end_threshold")).parse().ok()
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tlp {
    pub on: bool,
    /// "AC" or "battery", as TLP says it.
    pub mode: String,
}

/// None: TLP isn't installed.
pub fn tlp(pc: &Pc) -> Option<Tlp> {
    if !pc.have("tlp-stat") {
        return None;
    }
    let out = pc.run_for(20.0, ["tlp-stat", "-s"]).1;
    let get = |key: &str| {
        let row = |line: &str| line.split_once('=').filter(|(name, _)| name.trim() == key).map(|(_, value)| value.trim().to_string());
        out.lines().find_map(row).unwrap_or_default()
    };
    let service = !has_systemd(pc) || pc.run_for(10.0, ["systemctl", "is-enabled", "tlp.service"]).1.trim() == "enabled";
    Some(Tlp { on: get("State") == "enabled" && service, mode: Some(get("Mode")).filter(|mode| mode != "unknown").unwrap_or_default() })
}

/// Is the service that cools Intel processors on? None: it isn't installed, or only systemd could say.
pub fn thermald(pc: &Pc) -> Option<bool> {
    (pc.have("thermald") && has_systemd(pc)).then(|| pc.run_for(10.0, ["systemctl", "is-active", "thermald.service"]).0 == 0)
}

/// A program that keeps the PC from sleeping or the screen from turning off.
#[derive(Debug, Clone, PartialEq)]
pub struct Awake {
    pub who: String,
    pub why: String,
    pub what: String,
    pub pid: u64,
}

/// None: nobody could be asked.
pub fn awake(pc: &Pc) -> Option<Vec<Awake>> {
    const ASK: [&str; 7] =
        ["busctl", "--json=short", "call", "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager", "ListInhibitors"];
    if !has_systemd(pc) {
        return None;
    }
    let said = odd::json(pc, &["POWER"], 10.0, &ASK, |said| said.pointer("/data/0").is_some_and(Value::is_array))?;
    let rows = said.pointer("/data/0").and_then(Value::as_array).cloned().unwrap_or_default();
    let one = |row: &Value| {
        let word = |n: usize| row.get(n).and_then(Value::as_str).unwrap_or_default().to_string();
        let what: Vec<String> = word(0)
            .split(':')
            .filter_map(|what| match what {
                "sleep" => Some(tr!("sleep")),
                "idle" => Some(tr!("sleep and the screen turning off by themselves")),
                "shutdown" => Some(tr!("shutting down")),
                _ => None, // such as the power button, which the desktop handles itself
            })
            .collect();
        // the others only ask for a moment to get ready
        (["block", "block-weak"].contains(&&word(3)[..]) && !what.is_empty()).then(|| Awake {
            who: word(1),
            why: word(2),
            what: what.join(", "),
            pid: row.get(5).and_then(Value::as_u64).unwrap_or_default(),
        })
    };
    Some(rows.iter().filter_map(one).collect())
}

/// The action of the admin helper that asks powertop.
pub const LOOK: &str = "look-power";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Measured {
    /// What it is, how much of the time it runs, and how often it wakes the processor each second.
    pub consumers: Vec<[String; 3]>,
    /// A setting that would save power, and the command for it.
    pub settings: Vec<[String; 2]>,
}

/// What the admin helper said about powertop.
pub fn measured(lines: &[String]) -> Measured {
    let (mut found, mut part) = (Measured::default(), "");
    for line in lines {
        if let Some(name) = line.strip_prefix("@@ ") {
            part = if name == "consumers" { "consumers" } else { "settings" };
            continue;
        }
        let cells: Vec<&str> = line.split(';').map(str::trim).collect();
        match (part, &cells[..]) {
            (_, ["Usage" | "Description", ..]) => {}
            ("consumers", [usage, events, _, about, ..]) if !about.is_empty() => {
                found
                    .consumers
                    .push([about.trim_start_matches("[PID ").to_string(), (*usage).into(), (*events).into()].map(|cell| cell.trim().to_string()));
            }
            ("settings", [about, command, ..]) if !about.is_empty() => found.settings.push([(*about).into(), (*command).into()]),
            _ => {}
        }
    }
    for [about, ..] in &mut found.consumers {
        // "15] rcu_preempt" was a process with its number
        if let Some((pid, name)) = about.split_once("] ").filter(|(pid, _)| pid.bytes().all(|b| b.is_ascii_digit())) {
            *about = format!("{name} ({pid})");
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    #[test]
    fn what_keeps_it_awake() {
        let home = Home::new();
        home.pc.put("/run/systemd/system/x", "");
        let said = r#"{"type":"a(ssssuu)","data":[[["sleep","NetworkManager","turns off networks","delay",0,131],["sleep:idle","Player","plays a film","block",1000,55],["handle-power-key","Desk","handles it","block",1000,9],["sleep","Copier","copies","block-weak",1000,77]]]}"#;
        let pc = home.pc.clone().programs(&[("busctl", 0, said)]);
        assert_eq!(
            awake(&pc),
            Some(vec![
                Awake {
                    who: "Player".into(),
                    why: "plays a film".into(),
                    what: "sleep, sleep and the screen turning off by themselves".into(),
                    pid: 55
                },
                Awake { who: "Copier".into(), why: "copies".into(), what: "sleep".into(), pid: 77 }
            ])
        );
        assert_eq!(awake(&home.pc.clone().programs(&[("busctl", 1, "")])), None);
    }

    #[test]
    fn tlp_and_the_processor() {
        let home = Home::new();
        let pc = home.pc.clone().programs(&[]);
        assert_eq!((tlp(&pc), thermald(&pc), processor(&pc), limit(&pc, "BAT0")), (None, None, None, None));
        pc.put("/run/systemd/system/x", "");
        pc.put("/sys/devices/system/cpu/cpu0/cpufreq/scaling_driver", "amd-pstate-epp\n");
        pc.put("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor", "powersave\n");
        pc.put("/sys/class/power_supply/BAT0/charge_control_end_threshold", "80\n");
        let out = "+++ TLP Status\nState          = enabled\nMode           = battery\nPower source   = battery\n";
        let there = pc.clone().programs(&[
            ("tlp-stat", 0, out),
            ("systemctl is-enabled", 0, "enabled"),
            ("systemctl is-active", 3, "inactive"),
            ("thermald", 0, ""),
        ]);
        assert_eq!((tlp(&there), thermald(&there)), (Some(Tlp { on: true, mode: "battery".into() }), Some(false)));
        assert_eq!((processor(&pc), limit(&pc, "BAT0")), (Some("amd-pstate-epp, powersave".into()), Some(80)));
    }

    #[test]
    fn what_powertop_said() {
        let lines = [
            "@@ consumers",
            "Usage;Events/s;Category;Description",
            "  0.1%;  8.4;Process;[PID 3781] a tool",
            "  0.0%; 45.2;Timer;tick",
            "@@ settings",
            "Description;Script",
            "NMI watchdog;echo '0' > '/x';",
        ];
        let found = measured(&lines.map(String::from));
        assert_eq!(found.consumers, [["a tool (3781)", "0.1%", "8.4"], ["tick", "0.0%", "45.2"]].map(|row| row.map(String::from)));
        assert_eq!(found.settings, [["NMI watchdog", "echo '0' > '/x'"].map(String::from)]);
    }
}
