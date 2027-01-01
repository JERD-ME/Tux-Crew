// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which USB devices USBGuard lets in. Only root may ask it, so the lists come from the admin helper.

pub use crew_base::usb::{ACTION, LOOK, PROGRAM, Rule, Target, UNIT};

use crate::accounts::sections;
use crate::pc::Pc;
use crate::tr;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub runs: bool,
    /// Also after the next start.
    pub starts: bool,
    /// What no rule names can be used anyway.
    pub open: bool,
    /// It is thrown out, so that nobody sees it in the list.
    pub throws: bool,
    /// What is connected. While it doesn't run, all of them work.
    pub devices: Vec<Rule>,
    pub rules: Vec<Rule>,
    /// It didn't say what is connected or allowed.
    pub silent: bool,
    /// It is off, and the file with its rules can't be read.
    pub unreadable: bool,
}

impl Look {
    pub fn blocked(&self) -> usize {
        self.devices.iter().filter(|one| one.target != Target::Allow).count()
    }
}

pub fn any(pc: &Pc) -> bool {
    pc.have(PROGRAM)
}

pub fn read<S: AsRef<str>>(lines: &[S]) -> Look {
    let mut look = Look::default();
    for (name, body) in sections(lines) {
        let rules = || body.iter().filter_map(|line| Rule::of(line)).collect();
        match name {
            "state" => {
                look.runs = body.contains(&"runs yes");
                look.starts = body.contains(&"starts yes");
                look.open = body.contains(&"others allow");
                look.throws = body.contains(&"others reject");
            }
            "devices" | "connected" => look.devices = rules(),
            "rules" => look.rules = rules(),
            "silent" => look.silent = true,
            "unreadable" => look.unreadable = true,
            _ => {}
        }
    }
    look
}

/// What a device can do, by the numbers that it names. One that looks like a stick and also types is suspicious, so all of them are named.
pub fn kinds(device: &Rule) -> String {
    let mut all: Vec<String> = vec![];
    for kind in device.kinds() {
        let word = match (&kind[..2], &kind[3..]) {
            ("03", "01:01" | "00:01") => tr!("keyboard"),
            ("03", "01:02" | "00:02") => tr!("mouse"),
            ("03", _) => tr!("keys or buttons"),
            ("01", _) => tr!("sound"),
            ("02" | "0a", _) => tr!("modem or network"),
            ("06", _) => tr!("camera or phone"),
            ("07", _) => tr!("printer"),
            ("08", _) => tr!("storage"),
            ("09", _) => tr!("hub"),
            ("0b", _) => tr!("smart card reader"),
            ("0e", _) => tr!("webcam"),
            ("e0", _) => tr!("Bluetooth or wireless"),
            _ => tr!("something else"),
        };
        if !all.contains(&word) {
            all.push(word);
        }
    }
    all.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_and_rules() {
        let said = "@@ state\nruns yes\nstarts no\nothers block\n@@ devices\n1: allow id 1d6b:0002 name \"Hub\" with-interface 09:00:00\n\
2: block id 1234:5678 name \"Stick\" with-interface { 08:06:50 03:01:01 03:00:00 ff:00:00 }\n@@ rules\n1: allow id 1d6b:0002\nnonsense\n";
        let look = read(&said.lines().collect::<Vec<_>>());
        assert!(look.runs && !look.starts && !look.open);
        assert_eq!((look.devices.len(), look.rules.len(), look.blocked()), (2, 1, 1));
        assert_eq!(kinds(&look.devices[1]), "storage, keyboard, keys or buttons, something else");
        let off = read(&["@@ state", "runs no", "starts no", "others allow", "@@ connected", "allow id 1:2"]);
        assert!(!off.runs && off.open && off.devices.len() == 1);
        assert!(
            read(&["@@ state", "runs yes", "@@ silent", "@@ rules"]).silent && read(&["@@ unreadable"]).unreadable && !off.silent && !off.unreadable
        );
    }
}
