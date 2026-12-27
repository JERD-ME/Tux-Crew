// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Desktop notifications of scheduled runs. They work on every desktop that shows notifications, and a click on one opens the app where the desktop
//! supports that. A desktop without notifications never stops a run: then `send` says false, and the app shows the result the next time it is opened.

use std::collections::BTreeSet;

use crate::files::write_whole;
use crate::names;
use crate::pc::Pc;
use crate::tr;

pub(crate) const BUS: [&str; 3] = ["org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications"];
/// What the app is started with after a click.
pub const SHOW: &str = "--show-last-run";
/// And to wait for the click: with the title and the text after it.
pub const WAIT: &str = "--wait-for-click";
/// Seconds that a notification with buttons waits for an answer.
const DAY: f64 = 86400.0;

/// The systemd unit that waits for a click on the newest result.
fn last() -> String {
    format!("{}-notice", names::ID)
}

/// Is there a session that could show something? Without one, notify-send starts a bus of its own and waits for an answer that never comes.
fn bus(pc: &Pc) -> bool {
    let folder = pc.env_path("XDG_RUNTIME_DIR").unwrap_or_else(|| pc.path(format!("/run/user/{}", pc.uid)));
    pc.env("DBUS_SESSION_BUS_ADDRESS").is_some() || folder.join("bus").exists()
}

/// What the desktop's notifications can do. None: there are none.
fn abilities(pc: &Pc) -> Option<BTreeSet<String>> {
    let command = ["busctl", "--user", "--timeout=10", "call"].into_iter().chain(BUS).chain(["GetCapabilities"]);
    let (code, out) = pc.run_for(15.0, command);
    (code == 0).then(|| out.split('"').skip(1).step_by(2).map(String::from).collect()) // as 2 "actions" "body"
}

fn knows(pc: &Pc, option: &str) -> bool {
    pc.have("notify-send") && pc.run_for(10.0, ["notify-send", "--help"]).1.contains(option)
}

fn has_buttons(pc: &Pc) -> bool {
    knows(pc, "--action")
}

/// Some desktops take tags in the text for what they mean.
fn safe(text: &str, can: &BTreeSet<String>) -> String {
    if can.contains("body-markup") { text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") } else { text.into() }
}

/// The picture beside the text. The desktop only knows the name of one for apps in its menu, so this is a file of the app's own.
pub fn icon(pc: &Pc) -> String {
    const PICTURE: &[u8] = include_bytes!("../icon.png");
    let file = names::data(pc).join("icon.png");
    let there = std::fs::read(&file).is_ok_and(|old| old == PICTURE);
    let made = there || std::fs::create_dir_all(names::data(pc)).and_then(|()| write_whole(&file, PICTURE)).is_ok();
    made.then(|| file.to_str().map(String::from)).flatten().unwrap_or_else(|| names::ID.into())
}

/// buttons: the word that comes back, and what stands on it.
fn command(pc: &Pc, title: &str, text: &str, can: &BTreeSet<String>, buttons: &[(&str, &str)], urgent: bool) -> Vec<String> {
    let text = safe(text, can).replace('\\', r"\\"); // it makes a < of \074
    let mut out = ["notify-send", "-a", names::NAME, "-i", &icon(pc)].map(String::from).to_vec();
    if urgent {
        out.extend(["-u", "critical"].map(String::from));
    }
    out.extend(buttons.iter().map(|(word, shown)| format!("--action={word}={shown}")));
    out.extend([title.into(), text]);
    out
}

/// What systemd-run starts. It puts variables into the words, unless there are two $, but looks for the program under the name as it is.
fn started(app: &str, words: &[&str]) -> impl Iterator<Item = String> {
    std::iter::once(app.to_string()).chain(words.iter().map(|w| w.replace('$', "$$")))
}

/// Shows it with a button that opens this app with the summary. The run is over by the time of the click, so the app waits for it in a unit of its own.
fn send_with_click(pc: &Pc, title: &str, text: &str, app: &str) -> bool {
    pc.run_for(10.0, ["systemctl", "--user", "stop", &format!("{}.service", last())]); // an older result: its click would show this one
    let unit = format!("--unit={}", last());
    // without a description, systemd would write the whole text into the log
    let about = format!("--description={}, result of a scheduled run", names::NAME);
    let start = ["systemd-run", "--user", "--quiet", "--collect", &unit, &about, "--property=RuntimeMaxSec=1d", "--"].map(String::from);
    pc.run_for(20.0, start.into_iter().chain(started(app, &[WAIT, title, text]))).0 == 0
}

/// What the app does in that unit. The window gets a unit of its own as well, so that nothing limits it.
pub fn wait_for_click(pc: &Pc, title: &str, text: &str, app: &str) {
    let can = abilities(pc).unwrap_or_default();
    let mut shown = command(pc, title, text, &can, &[("default", &tr!("Open")), ("show", &tr!("Show the summary"))], false);
    // on Wayland the click can come with the permission to bring a window to the front
    if knows(pc, "--activation-token-fd") {
        shown.insert(1, "--activation-token-fd=1".into());
    }
    let said = pc.run_for(DAY, shown).1;
    let (clicked, others): (Vec<_>, Vec<_>) = said.split_whitespace().partition(|word| ["default", "show"].contains(word));
    if clicked.is_empty() {
        return;
    }
    let token = others.last().map(|token| format!("--setenv=XDG_ACTIVATION_TOKEN={token}"));
    let start = ["systemd-run", "--user", "--quiet", "--collect"].map(String::from).into_iter().chain(token).chain(["--".into()]);
    pc.run_for(20.0, start.chain(started(app, &[SHOW])));
}

/// app: the program that a click opens with the summary. urgent: it stays until it is closed. Says whether the notification was shown.
pub fn send(pc: &Pc, title: &str, text: &str, app: Option<&str>, urgent: bool) -> bool {
    if !bus(pc) {
        return false;
    }
    let can = abilities(pc);
    if let (Some(can), Some(app)) = (&can, app)
        && can.contains("actions")
        && has_buttons(pc)
        && send_with_click(pc, title, text, app)
    {
        return true;
    }
    if pc.have("notify-send") {
        return pc.run_for(20.0, command(pc, title, text, &can.unwrap_or_default(), &[], urgent)).0 == 0;
    }
    let Some(can) = can else { return false };
    let text = safe(text, &can);
    let hints: &[&str] = if urgent { &["1", "urgency", "y", "2"] } else { &["0"] };
    let start = ["busctl", "--user", "--timeout=10", "call", "--"].into_iter().chain(BUS);
    let icon = icon(pc);
    let what = ["Notify", "susssasa{sv}i", names::NAME, "0", &icon, title, &text, "0"];
    pc.run_for(15.0, start.chain(what).chain(hints.iter().copied()).chain(["-1"])).0 == 0
}

/// A notification with buttons: for each the word that comes back, and what stands on it. `chosen` hears which one was pressed, in a thread of its
/// own, and "" when it was closed without. Says whether it was shown.
pub fn ask(pc: &Pc, title: &str, text: &str, buttons: &[(&str, &str)], chosen: impl FnOnce(&str) + Send + 'static) -> bool {
    let can = if bus(pc) { abilities(pc).unwrap_or_default() } else { BTreeSet::new() };
    if !can.contains("actions") || !has_buttons(pc) {
        return send(pc, title, text, None, false);
    }
    let (pc, command) = (pc.clone(), command(pc, title, text, &can, buttons, false));
    std::thread::Builder::new().spawn(move || chosen(&pc.run_for(DAY, command).1)).is_ok()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// A PC whose programs are scripts in a folder. They write down what they are told.
    struct Bench {
        pc: Pc,
        dir: PathBuf,
        _folder: tempfile::TempDir,
    }

    fn bench() -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("programs");
        fs::create_dir(&dir).unwrap();
        for program in ["bash", "cat"] {
            symlink(format!("/bin/{program}"), dir.join(program)).unwrap();
        }
        let pc = Pc::pretend(folder.path()).with_env("PATH", &dir).with_env("XDG_RUNTIME_DIR", &dir);
        Bench { pc: pc.with_env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/made/up"), dir, _folder: folder }
    }

    impl Bench {
        fn program(&self, name: &str, script: &str) {
            let dir = self.dir.display();
            let note = format!(
                "if [[ \"$1\" != --help && \"$*\" != *GetCapabilities* ]]; then printf \"%s|\" {name} \"$@\" >>{dir}/said; echo >>{dir}/said; fi"
            );
            let file = self.dir.join(name);
            // written by another process: a file that a thread of these tests still has open for writing can't be started
            let part = self.dir.join(format!("{name}.part"));
            fs::write(&part, format!("#!{dir}/bash\n{note}\n{script}\n")).unwrap();
            assert!(std::process::Command::new("cp").args([&part, &file]).status().unwrap().success());
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn desktop(&self, can: &[&str]) {
            let words: Vec<String> = can.iter().map(|c| format!("\"{c}\"")).collect();
            self.program("busctl", &format!("[[ \"$*\" == *GetCapabilities* ]] && echo 'as {} {}'; exit 0", can.len(), words.join(" ")));
        }

        fn said(&self) -> String {
            fs::read_to_string(self.dir.join("said")).unwrap_or_default()
        }

        fn send(&self, title: &str, text: &str) -> bool {
            send(&self.pc, title, text, None, false)
        }

        fn ask(&self) -> bool {
            ask(&self.pc, "Title", "Text", &[("go", "Go")], |_| panic!("nobody was asked"))
        }
    }

    #[test]
    fn nothing_there() {
        let bench = bench();
        assert!(!bench.send("Title", "Text"));
        bench.program("busctl", "exit 1");
        bench.program("notify-send", "exit 1");
        assert!(!send(&bench.pc, "Title", "Text", Some("/app"), false));
        assert!(!bench.ask());
    }

    /// notify-send would start a bus of its own then, wait for an answer that never comes, and leave the bus behind.
    #[test]
    fn without_a_session_nothing_is_asked() {
        let mut bench = bench();
        bench.program("notify-send", "exit 0");
        bench.desktop(&["body"]);
        bench.pc = bench.pc.clone().with_env("DBUS_SESSION_BUS_ADDRESS", "");
        assert!(!bench.send("Title", "Text"));
        assert!(!bench.ask());
        assert_eq!(bench.said(), "");
        fs::write(bench.dir.join("bus"), "").unwrap(); // where it is without being told
        assert!(bench.send("Title", "Text"));
    }

    #[test]
    fn an_urgent_one() {
        let bench = bench();
        bench.desktop(&["body"]);
        assert!(send(&bench.pc, "Title", "Text", None, true));
        assert!(bench.said().contains("|Title|Text|0|1|urgency|y|2|-1|"), "{}", bench.said());
        assert!(bench.said().contains("|call|--|")); // or busctl takes the -1 at the end for an option
        bench.program("notify-send", "exit 0");
        assert!(send(&bench.pc, "Title", "Text", None, true));
        assert!(bench.said().contains("|-u|critical|Title|Text|"));
    }

    #[test]
    fn without_the_usual_program() {
        let bench = bench();
        bench.desktop(&["body"]);
        assert!(bench.send("Title", "Text & more"));
        let icon = names::data(&bench.pc).join("icon.png");
        assert!(
            bench.said().contains(&format!("|Notify|susssasa{{sv}}i|Tux Crew|0|{}|Title|Text & more|0|0|-1|", icon.display())),
            "{}",
            bench.said()
        );
        assert!(fs::read(icon).unwrap().starts_with(b"\x89PNG"));
    }

    #[test]
    fn text_is_never_taken_for_markup() {
        let bench = bench();
        bench.program("notify-send", "exit 0");
        bench.desktop(&["body", "body-markup"]);
        assert!(bench.send("A & B", "1 < 2 & 3"));
        assert!(bench.said().contains("|A & B|1 &lt; 2 &amp; 3|"));
    }

    /// notify-send turns \074 into <, after the text was made safe. So a disk with an odd name could put a link into the notification.
    #[test]
    fn backslashes_stay_backslashes() {
        let bench = bench();
        bench.program("notify-send", "exit 0");
        bench.desktop(&["body", "body-markup"]);
        assert!(bench.send("Title", r"Disk \074img\076 C:\new"));
        assert!(bench.said().contains(r"|Disk \\074img\\076 C:\\new|"));
        fs::remove_file(bench.dir.join("notify-send")).unwrap();
        assert!(bench.send("Title", r"C:\old")); // the other way takes the text as it is
        assert!(bench.said().contains(r"|C:\old|"));
    }

    #[test]
    fn an_old_program_without_buttons() {
        let bench = bench();
        bench.program("notify-send", "exit 0");
        bench.desktop(&["body", "actions"]);
        assert!(send(&bench.pc, "Title", "Text", Some("/my app"), false));
        let icon = names::data(&bench.pc).join("icon.png");
        assert!(bench.said().contains(&format!("notify-send|-a|Tux Crew|-i|{}|Title|Text|", icon.display())), "{}", bench.said());
        assert!(!bench.said().contains("systemd-run"));
    }

    #[test]
    fn a_click_opens_the_app() {
        let bench = bench();
        bench.program("notify-send", r#"[[ "$1" == --help ]] && echo "  -A, --action=[NAME=]Text"; [[ "$*" == *--action* ]] && echo show; exit 0"#);
        bench.program("systemctl", "exit 0");
        // systemd puts variables into the words after the program that it starts, and makes $$ a $
        let real = Pc::real().which("sed").unwrap();
        symlink(real, bench.dir.join("sed")).unwrap();
        let start = concat!(
            r#"while [[ "$1" != -- ]]; do shift; done; shift; a=("$1"); shift"#,
            "\n",
            r#"for w in "$@"; do a+=("$(sed 's/[$][$]/\x01/g; s/[$]{X}//g; s/\x01/$/g' <<<"$w")"); done"#,
        );
        let end = r#"printf "%s|" STARTS "${a[@]}" >>DIR/said; echo >>DIR/said; exit 0"#.replace("DIR", &bench.dir.display().to_string());
        bench.program("systemd-run", &format!("{start}\n{end}"));
        bench.desktop(&["body", "actions", "body-markup"]);
        let (app, title, text) = ("/my $$app/${X}", "Title", "A & B for ${X}");
        assert!(send(&bench.pc, title, text, Some(app), false));
        assert!(bench.said().ends_with("|\nSTARTS|/my $$app/${X}|--wait-for-click|Title|A & B for ${X}|\n"), "{}", bench.said());
        assert!(bench.said().contains("--unit=tux-crew-notice|--description=Tux Crew, result of a scheduled run|--property=RuntimeMaxSec=1d|"));
        let after = |help: &str, says: &str| {
            let help = format!(r#"[[ "$1" == --help ]] && echo "{help}""#);
            bench.program("notify-send", &format!("{help}; [[ \"$*\" == *--action=* ]] && printf '{says}'; exit 0"));
            let before = bench.said().len();
            wait_for_click(&bench.pc, title, text, app);
            bench.said().split_off(before)
        };
        let said = after("--action", "show\\n");
        assert!(said.contains("|--action=default=Open|--action=show=Show the summary|Title|A &amp; B for ${X}|\n"), "{said}");
        assert!(said.ends_with("|--collect|--|/my $$app/${X}|--show-last-run|\nSTARTS|/my $$app/${X}|--show-last-run|\n"), "{said}");
        // newer ones also tell the permission to come to the front
        let said = after("--action --activation-token-fd=FD", "a1_TIME0\\nshow\\n");
        assert!(said.contains("notify-send|--activation-token-fd=1|"), "{said}");
        assert!(said.contains("|--setenv=XDG_ACTIVATION_TOKEN=a1_TIME0|--|") && said.ends_with("|--show-last-run|\n"), "{said}");
        // closed without a click
        assert!(!after("--action --activation-token-fd=FD", "").contains("systemd-run"));
    }

    #[test]
    fn a_question() {
        let bench = bench();
        bench.program("notify-send", r#"[[ "$1" == --help ]] && echo "--action"; [[ "$*" == *--action* ]] && echo skip; exit 0"#);
        bench.desktop(&["body", "actions"]);
        let (tell, hear) = mpsc::channel();
        assert!(ask(&bench.pc, "Title", "Text", &[("go", "Go"), ("skip", "Skip")], move |word| tell.send(word.to_string()).unwrap()));
        assert_eq!(hear.recv_timeout(Duration::from_secs(5)).unwrap(), "skip");
        assert!(bench.said().contains("|--action=go=Go|--action=skip=Skip|"));
    }
}
