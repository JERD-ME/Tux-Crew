// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Printers, through the tools of CUPS: which there are, what waits there, and why nothing comes out. Adding one stays with the system's settings.

use std::collections::HashMap;

pub use crew_base::printers::{ACTION, SERVICE, is_name};

use crate::odd;
use crate::pc::{Pc, TOO_SLOW};
use crate::tr;

/// How long the tools may take. A printer in the network that is off makes them wait.
const SOON: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Ready,
    Printing,
    /// Somebody or a failure has stopped it. What is sent to it waits until it is started again.
    Stopped,
    /// It takes nothing.
    Refuses,
    /// Another PC or the printer itself offers it, and nobody has set it up here.
    Near,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Printer {
    /// As the tools call it.
    pub name: String,
    pub title: String,
    pub place: String,
    /// Such as "usb" or "ipp".
    pub way: String,
    pub state: State,
    /// What it says about itself, in its own words.
    pub says: String,
    /// What is the matter, such as "media-empty".
    pub reasons: Vec<String>,
    pub default: bool,
    pub papers: Vec<Paper>,
}

/// Something that waits to be printed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Paper {
    pub number: u32,
    pub printer: String,
    /// Whose it is.
    pub who: String,
    pub mine: bool,
    pub bytes: u64,
    /// As the tool says it.
    pub since: String,
    /// The document. Not every system tells it.
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Printing {
    /// The service answers.
    pub runs: bool,
    /// One of its answers never came, so something can be missing.
    pub slow: bool,
    pub printers: Vec<Printer>,
}

impl Printing {
    /// Why something can be missing in it.
    pub fn unsure(&self) -> Option<String> {
        match () {
            () if !self.runs => Some(tr!("The print service doesn't answer.")),
            () if self.slow => Some(tr!("The print service didn't answer in time, so something can be missing in this list.")),
            () => None,
        }
    }
}

pub fn any(pc: &Pc) -> bool {
    pc.have("lpstat")
}

fn ask(pc: &Pc, cmd: &[&str]) -> String {
    answer(pc, cmd).unwrap_or_default()
}

/// None: it took too long. A service on another PC can be out of reach.
fn answer(pc: &Pc, cmd: &[&str]) -> Option<String> {
    let has = |out: &str, words: &[&str]| words.iter().any(|word| out.contains(word));
    let fits = |out: &str| match cmd {
        ["lpstat", "-r"] => has(out, &["scheduler is "]),
        ["lpstat", "-l", "-p"] => out.is_empty() || has(out, &["printer "]),
        ["lpstat", "-v"] => out.is_empty() || has(out, &["device for "]),
        _ => true,
    };
    match odd::ask_or(pc, &["PRINTERS"], SOON, cmd, |out| fits(out).then(|| out.to_string())) {
        Err(TOO_SLOW) => None,
        said => Some(said.unwrap_or_default()),
    }
}

pub fn read(pc: &Pc) -> Printing {
    if !ask(pc, &["lpstat", "-r"]).contains("scheduler is running") {
        return Printing::default();
    }
    let said = answer(pc, &["lpstat", "-l", "-p"]);
    // without the list of those that are set up, nobody knows which ones aren't
    let known = said.is_some();
    let mut slow = !known;
    let mut printers = printers(&said.unwrap_or_default());
    let mut ask = |cmd: &[&str]| {
        let said = answer(pc, cmd);
        slow |= said.is_none();
        said.unwrap_or_default()
    };
    let default = ask(&["lpstat", "-d"]).lines().find_map(|line| Some(line.split_once("destination: ")?.1.trim().to_string()));
    let ways = ask(&["lpstat", "-v"]);
    let ways: HashMap<&str, &str> = ways.lines().filter_map(|line| line.strip_prefix("device for ")?.split_once(": ")).collect();
    let closed = ask(&["lpstat", "-a"]);
    let closed: Vec<&str> = closed.lines().filter_map(|line| Some(line.split_once(" not accepting requests")?.0)).collect();
    let papers = papers(pc);
    slow |= papers.is_none();
    let papers = papers.unwrap_or_default();
    let near = answer(pc, &["lpstat", "-e"]);
    slow |= near.is_none();
    for name in near.filter(|_| known).unwrap_or_default().lines().map(str::trim).filter(|name| is_name(name)) {
        if !printers.iter().any(|p| p.name == name) {
            printers.push(Printer { name: name.into(), state: State::Near, ..Printer::default() });
        }
    }
    for p in &mut printers {
        p.default = default.as_deref() == Some(&p.name);
        p.way = ways.get(&p.name[..]).and_then(|device| device.split_once(':')).map_or(String::new(), |(way, _)| way.to_lowercase());
        p.papers = papers.iter().filter(|paper| paper.printer == p.name).cloned().collect();
        if p.state == State::Ready && closed.contains(&&p.name[..]) {
            p.state = State::Refuses;
        }
    }
    printers.sort_by_key(|p| (p.state == State::Near, !p.default, p.papers.is_empty(), p.title.to_lowercase()));
    Printing { runs: true, slow, printers }
}

/// "printer NAME is idle.  enabled since …", and below it lines that begin with a tab.
fn printers(out: &str) -> Vec<Printer> {
    let mut all: Vec<Printer> = vec![];
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("printer ") {
            let Some((name, rest)) = rest.split_once(' ') else { continue };
            let state = match rest {
                _ if rest.starts_with("now printing") => State::Printing,
                _ if rest.starts_with("disabled since") => State::Stopped,
                _ if rest.starts_with("is holding new jobs") => State::Stopped,
                _ => State::Ready,
            };
            if is_name(name) {
                all.push(Printer { name: name.into(), state, ..Printer::default() });
            }
            continue;
        }
        let (Some(p), Some(line)) = (all.last_mut(), line.strip_prefix('\t')) else { continue };
        match line.split_once(':') {
            Some(("Description", title)) => p.title = title.trim().into(),
            Some(("Location", place)) => p.place = place.trim().into(),
            Some(("Alerts", all)) => p.reasons = all.split_whitespace().filter(|one| *one != "none").map(str::to_string).collect(),
            Some((
                "Form mounted"
                | "Content types"
                | "Printer types"
                | "Connection"
                | "Interface"
                | "On fault"
                | "After fault"
                | "Users allowed"
                | "Forms allowed"
                | "Banner required"
                | "Charset sets"
                | "Default pitch"
                | "Default page size"
                | "Default port settings",
                _,
            )) => {}
            // its own words stand first
            _ if p.title.is_empty() && p.says.is_empty() && !line.starts_with('\t') && line.trim() != "reason unknown" => p.says = line.trim().into(),
            _ => {}
        }
    }
    all
}

/// "office-12               alex              1024   Mon 01 Jan 2026 10:00:00 AM CET". None: it took too long.
fn papers(pc: &Pc) -> Option<Vec<Paper>> {
    let out = answer(pc, &["lpstat", "-o"])?;
    let me = pc.run_for(SOON, ["id", "-un"]).1;
    let titles = if out.trim().is_empty() || !pc.have("lpq") { HashMap::new() } else { titles(&ask(pc, &["lpq", "-a"])) };
    let one = |line: &str| {
        let mut words = line.split_whitespace();
        let (printer, number) = words.next()?.rsplit_once('-')?;
        let (who, bytes) = (words.next()?, words.next()?);
        let number = number.parse().ok()?;
        Some(Paper {
            number,
            printer: printer.into(),
            who: who.into(),
            mine: who == me.trim(),
            bytes: bytes.parse().ok()?,
            since: words.collect::<Vec<_>>().join(" "),
            title: titles.get(&number).cloned().unwrap_or_default(),
        })
    };
    Some(out.lines().filter(|line| !line.starts_with(char::is_whitespace)).filter_map(one).collect())
}

/// "active  alex    12      Report.pdf                      1024 bytes"
fn titles(out: &str) -> HashMap<u32, String> {
    let one = |line: &str| {
        let rest = line.trim_end().strip_suffix(" bytes")?;
        let (rest, _size) = rest.trim_end().rsplit_once(' ')?;
        let mut rest = rest;
        let mut word = || {
            let (word, more) = rest.trim_start().split_once(' ')?;
            rest = more;
            Some(word)
        };
        let (_rank, _who) = (word()?, word()?);
        let number = word()?.parse().ok()?;
        Some((number, rest.trim().to_string()))
    };
    out.lines().filter_map(one).filter(|(_, title): &(u32, String)| !title.is_empty()).collect()
}

impl Printer {
    pub fn words(&self) -> String {
        if self.title.is_empty() { self.name.replace('_', " ") } else { self.title.clone() }
    }

    pub fn state_words(&self) -> String {
        match self.state {
            State::Ready => tr!("Ready"),
            State::Printing => tr!("Printing"),
            State::Stopped => tr!("Stopped"),
            State::Refuses => tr!("Takes nothing"),
            State::Near => tr!("Found in the network"),
        }
    }

    /// How it is connected, as far as that is known.
    pub fn way_words(&self) -> String {
        match self.way.as_str() {
            "" => String::new(),
            "usb" => tr!("USB cable"),
            "hp" | "hpfax" => tr!("HP's own driver"),
            "cups-pdf" | "file" => tr!("Writes files, no real printer"),
            "ipp" | "ipps" | "http" | "https" | "dnssd" | "socket" | "lpd" | "smb" | "beh" | "implicitclass" => tr!("Network"),
            other => other.into(),
        }
    }

    /// What is the matter with it, one line each.
    pub fn trouble(&self) -> Vec<String> {
        let mut all: Vec<String> = vec![];
        for reason in &self.reasons {
            let words = reason_words(reason);
            if !words.is_empty() && !all.contains(&words) {
                all.push(words);
            }
        }
        all
    }
}

/// The words of the standard for what can be wrong with a printer. How grave it is stands behind them, and doesn't matter here.
fn reason_words(reason: &str) -> String {
    let bare = ["-error", "-warning", "-report"].iter().find_map(|end| reason.strip_suffix(end)).unwrap_or(reason);
    match bare {
        "media-empty" | "media-needed" => tr!("There is no paper in it."),
        "media-low" => tr!("The paper is almost used up."),
        "media-jam" => tr!("Paper is stuck in it."),
        "door-open" | "cover-open" | "interlock-open" => tr!("A door or a cover is open."),
        "toner-empty" | "marker-supply-empty" => tr!("The ink or toner is used up."),
        "toner-low" | "marker-supply-low" => tr!("The ink or toner is almost used up."),
        "marker-waste-full" | "marker-waste-almost-full" => tr!("Its container for waste ink or toner is full."),
        "output-area-full" => tr!("The tray for finished pages is full."),
        "input-tray-missing" | "output-tray-missing" => tr!("A tray is missing."),
        "offline" | "shutdown" => tr!("It is off or can't be reached."),
        "connecting-to-device" => tr!("The PC is trying to reach it."),
        "timed-out" => tr!("It didn't answer in time."),
        "paused" => tr!("It was stopped."),
        "hold-new-jobs" => tr!("It keeps new documents waiting."),
        "cups-missing-filter" | "cups-insecure-filter" => tr!("Its driver isn't complete. Set the printer up again in the system's settings."),
        "cups-pki-invalid" | "cups-pki-expired" | "cups-pki-changed" | "cups-pki-unknown" => tr!("Its certificate isn't accepted."),
        "none" => String::new(),
        _ => tr!("It reports: {reason}", reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub const PRINTERS: &str = "printer office disabled since Fri 25 Dec 2026 10:00:00 AM CET -\n\tUnable to locate printer\n\tForm mounted:\n\tContent \
        types: any\n\tPrinter types: unknown\n\tDescription: Office Laser 200\n\tAlerts: offline-report media-empty-error media-needed\n\tLocation: \
        First floor\n\tConnection: direct\n\tInterface: /etc/cups/ppd/office.ppd\n\tOn fault: no alert\n\tAfter fault: continue\n\tUsers \
        allowed:\n\t\t(all)\n\tForms allowed:\n\t\t(none)\nprinter Photo_Jet now printing Photo_Jet-14.  enabled since Fri 25 Dec 2026\n\t\
        Description: \n\tAlerts: none\nprinter old is idle.  enabled since Fri 25 Dec 2026\n\tDescription: Old one\n\tAlerts: com.example.odd\n";

    fn pc(folder: &std::path::Path) -> Pc {
        Pc::pretend(folder).answers(|cmd| {
            let out = match cmd {
                ["lpq"] => "",
                ["lpstat", "-r"] => "scheduler is running\n",
                ["lpstat", "-l", "-p"] => PRINTERS,
                ["lpstat", "-d"] => "system default destination: office\n",
                ["lpstat", "-v"] => "device for office: ipp://alex:secret@192.0.2.7/ipp\ndevice for Photo_Jet: usb://Example/Jet?serial=1\n",
                ["lpstat", "-a"] => "office accepting requests since Fri\nold not accepting requests since Fri 25 Dec 2026 -\n\treason unknown\n",
                ["lpstat", "-e"] => "office\nPhoto_Jet\nold\nHall_Printer\n-odd\n",
                ["lpstat", "-o"] => {
                    "office-12               alex              1048576   Fri 25 Dec 2026 10:00:00 AM CET\n\
                     office-13               kim                  1024   Fri 25 Dec 2026 10:05:00 AM CET\n\
                     Photo_Jet-14            unknown              2048   Fri 25 Dec 2026 10:06:00 AM CET\n"
                }
                ["lpq", "-a"] => {
                    "Rank    Owner   Job     File(s)                         Total Size\n\
                     1st     alex    12      Tax return 2025.pdf             1048576 bytes\nactive  unknown 14      (stdin)  2048 bytes\n"
                }
                ["id", "-un"] => "alex\n",
                _ => return None,
            };
            Some((0, out.into()))
        })
    }

    #[test]
    fn a_service_that_does_not_answer_in_time() {
        let folder = tempfile::tempdir().unwrap();
        let all = read(&pc(folder.path()).answers(|cmd| match cmd {
            ["lpstat", "-r"] => Some((0, "scheduler is running".into())),
            ["lpstat", "-e"] => Some((0, "office".into())),
            ["lpstat", "-l", "-p"] => Some((TOO_SLOW, String::new())),
            _ => None,
        }));
        assert!(all.runs && all.slow && all.printers.is_empty(), "{all:?}"); // not as one that is only found in the network
        // a printer that takes nothing would look like one that is ready
        for late in ["-a", "-v", "-d"] {
            let all = read(&pc(folder.path()).answers(move |cmd| match cmd {
                ["lpstat", "-r"] => Some((0, "scheduler is running".into())),
                ["lpstat", "-l", "-p"] => Some((0, "printer office is idle.  enabled since now".into())),
                ["lpstat", one] if *one == late => Some((TOO_SLOW, String::new())),
                _ => None,
            }));
            assert!(all.runs && all.slow && all.printers.len() == 1, "{late}: {all:?}");
        }
    }

    #[test]
    fn printers_and_what_waits_there() {
        let folder = tempfile::tempdir().unwrap();
        let pc = pc(folder.path());
        let all = read(&pc);
        assert!(all.runs);
        let names: Vec<(&str, State)> = all.printers.iter().map(|p| (&p.name[..], p.state)).collect();
        let wanted = [("office", State::Stopped), ("Photo_Jet", State::Printing), ("old", State::Refuses), ("Hall_Printer", State::Near)];
        assert_eq!(names, wanted);
        let office = &all.printers[0];
        assert_eq!((&office.words()[..], &office.place[..], &office.says[..]), ("Office Laser 200", "First floor", "Unable to locate printer"));
        assert!(office.default && office.way_words() == "Network" && all.printers[1].way_words() == "USB cable");
        assert_eq!(office.trouble(), ["It is off or can't be reached.", "There is no paper in it."]);
        assert_eq!(all.printers[2].trouble(), ["It reports: com.example.odd"]);
        assert_eq!(all.printers[1].words(), "Photo Jet");
        let papers: Vec<(u32, bool, u64, &str)> = office.papers.iter().map(|p| (p.number, p.mine, p.bytes, &p.title[..])).collect();
        assert_eq!(papers, [(12, true, 1048576, "Tax return 2025.pdf"), (13, false, 1024, "")]);
        assert_eq!(office.papers[0].since, "Fri 25 Dec 2026 10:00:00 AM CET");
    }

    #[test]
    fn a_service_that_does_not_run() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("lpstat", 1, "lpstat: Bad file descriptor\n")]);
        assert!(any(&pc) && read(&pc) == Printing::default());
        assert!(!any(&Pc::pretend(tempfile::tempdir().unwrap().path())));
    }
}
