// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Printers: what only an administrator may do with them. Nothing here adds, changes or removes one.

use crew_base::ended;
use crew_base::printers::{SERVICE, is_name, is_number};

use crate::helper::{Helper, Step, WRONG};

/// printing <restart | cancel NUMBER… | start NAME>
pub fn printing(h: &mut Helper, words: &[&str]) -> Step {
    match *words {
        ["restart"] if h.unit("LoadState", SERVICE) == "loaded" => {
            h.step_saying(&["systemctl", "restart", "--", SERVICE], "The print service was restarted.")
        }
        ["restart"] => h.unsupported(),
        ["cancel", ref numbers @ ..] if !numbers.is_empty() && numbers.iter().all(|n| is_number(n)) => {
            // one can be printed by now, which must not keep the others
            let failed = numbers.iter().filter(|number| h.step(&["cancel", number]).is_err()).count();
            match (failed, numbers.len()) {
                (0, 1) => h.say("It isn't printed any more."),
                (0, _) => h.say("None of these is printed any more."),
                (_, 1) => return Err(ended::FAILED),
                (failed, all) => return h.end(ended::PARTLY, format!("{failed} of {all} couldn't be stopped. They may be printed already.")),
            }
            Ok(())
        }
        ["start", name] if is_name(name) => {
            there(h, name)?;
            h.step(&["cupsenable", name])?;
            h.step_saying(&["cupsaccept", name], "It prints again.")
        }
        _ => h.end(WRONG, "Refused: that isn't a printer."),
    }
}

/// The tools take a name that they don't know for something else.
fn there(h: &Helper, name: &str) -> Step {
    let known = h.ask(&["lpstat", "-p"]);
    if known.lines().iter().any(|line| line.strip_prefix("printer ").and_then(|rest| rest.split(' ').next()) == Some(name)) {
        return Ok(());
    }
    h.end(ended::FAILED, format!("There is no printer {name} on this PC."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn what_can_be_done() {
        let b = Bench::new();
        b.tells(&["cancel", "cupsenable", "cupsaccept"]);
        b.program("lpstat", "echo 'printer office disabled since Fri -'; printf '\\toffline\\n'; echo 'printer 12 is idle.'");
        b.program("systemctl", "case \"$*\" in 'show -p LoadState --value -- cups.service') echo loaded ;; *) echo \"RAN systemctl $*\" ;; esac");
        let mut h = b.helper();
        for (asked, said) in [
            ("printing restart", "RAN systemctl restart -- cups.service\nThe print service was restarted.\n"),
            ("printing cancel 14", "RAN cancel 14\nIt isn't printed any more.\n"),
            ("printing cancel 14 15", "RAN cancel 14\nRAN cancel 15\nNone of these is printed any more.\n"),
            ("printing start office", "RAN cupsenable office\nRAN cupsaccept office\nIt prints again.\n"),
        ] {
            assert_eq!((h.act(asked), b.said()), (Ok(()), said.to_string()), "{asked}");
        }
        assert_eq!((h.act("printing start offline"), b.said()), (Err(ended::FAILED), "There is no printer offline on this PC.\n".into()));
        for wrong in [
            "printing",
            "printing clear office",
            "printing cancel",
            "printing cancel 14 -a",
            "printing cancel office",
            "printing cancel -a",
            "printing start a/b",
            "printing stop office",
        ] {
            assert_eq!((h.act(wrong), b.said()), (Err(WRONG), "Refused: that isn't a printer.\n".into()), "{wrong}");
        }
    }

    #[test]
    fn without_the_service() {
        let b = Bench::new();
        b.program("systemctl", "echo not-found");
        assert_eq!(b.helper().act("printing restart"), Err(ended::MISSING));
    }
}
