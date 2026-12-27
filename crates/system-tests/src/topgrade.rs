// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The step with a real Topgrade, whose file is the first word. The tools that it finds are made up, so nothing is updated.

use std::fs;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

use crew::pc::{Emit, Pc};
use crew::step::ended;
use crew::topgrade;

use crate::bench::Bench;
use crate::distro::{UID, USER, account, own_file};

const HOME: &str = "/home/alex";
const AS_USER: &str = "topgrade-user";
/// Each writes down how it was called.
const TOOLS: [&str; 13] =
    ["pipx", "rustup", "npm", "code", "flatpak", "snap", "fwupdmgr", "sudo", "ssh", "deb-get", "pkexec", "needrestart", "notes"];
/// The settings that could make it wait, ask or go elsewhere.
const SETTINGS: &str = "[misc]\nrun_in_tmux = true\nsudo_loop = true\nremote_topgrades = [\"other\"]\nno_retry = false\nnotify_end = \"always\"\n
[commands]\n\"My notes\" = \"notes\"\n";
/// Its own command of the user. It tries to get admin rights, and doesn't end when it is told to.
const NOTES: &str = "echo 'my notes' >> ~/calls\nsudo -n true || echo 'kept away' >> ~/calls\ntest -e ~/slow || exit 0\n(trap '' TERM INT HUP; sleep 6; echo late >> ~/calls) &\necho slow >> ~/calls\nsleep 60";

pub fn run(b: &mut Bench) {
    account(USER, UID);
    let real = fs::read(b.words.first().expect("the file of Topgrade")).expect("the file of Topgrade");
    own_file(UID, &format!("{HOME}/.cargo/bin/topgrade"), real);
    for tool in TOOLS {
        let answer = match tool {
            "npm" => "case \"$1\" in --version|version) echo 10.9.2; exit;; root|prefix) echo ~/.npm; exit;; esac",
            "code" => "case \"$1\" in --version) printf '1.110.0\\nx\\nx64\\n'; exit;; esac",
            "rustup" => "test -e ~/works || { echo 'rustup: no network'; echo \"rustup $*\" >> ~/calls; exit 1; }",
            "notes" => NOTES,
            _ => "",
        };
        own_file(UID, &format!("{HOME}/.local/bin/{tool}"), format!("#!/bin/sh\n{answer}\necho \"{tool} $*\" >> ~/calls\necho \"{tool} did it\"\n"));
    }
    own_file(UID, &format!("{HOME}/.npm/lib/x"), "");
    own_file(UID, &format!("{HOME}/.config/topgrade.toml"), SETTINGS);
    b.sh(&["sh", "-c", "chmod 755 /home/alex/.local/bin/* /home/alex/.cargo/bin/*"]);
    let program = std::env::current_exe().expect("this program");
    let ended = Command::new(program).arg(AS_USER).env("HOME", HOME).env("USER", USER).current_dir(HOME).uid(UID).gid(UID).status();
    b.expect("everything as an ordinary user", ended.as_ref().is_ok_and(|s| s.success()), &ended);
}

/// Like the live output: it can draw, so programs get a terminal.
#[derive(Default)]
struct Screen(String);
impl Emit for Screen {
    fn line(&mut self, text: &str) {
        self.0 += text;
        self.0.push('\n');
    }
    fn draws(&self) -> bool {
        true
    }
    fn draw(&mut self, text: &str) {
        self.0 += text;
    }
}

fn calls(pc: &Pc) -> String {
    let calls = fs::read_to_string(pc.home.join("calls")).unwrap_or_default();
    let _ = fs::remove_file(pc.home.join("calls"));
    calls
}

pub fn as_user(b: &mut Bench) {
    let pc = b.pc.clone().with_env("TOPGRADE_KEEP_END", "1");
    let Some(fix) = topgrade::step(&pc) else { return b.expect("it is found below ~/.cargo", false, pc.home) };
    let mut rows: Vec<String> = vec![];
    let code = fix.preview.as_ref().expect("a list")(&pc, &mut rows).code;
    let has = |text: &str| rows.iter().any(|row| row.contains(text));
    let wanted = ["pipx upgrade-all", "rustup update", "npm update", "My notes: "];
    b.expect("the commands are listed", code == ended::DONE && wanted.iter().all(|w| has(w)), &rows);
    let not = ["sudo", "pkexec", "dnf", "apt", "pacman", "zypper", "flatpak update", "snap", "fwupdmgr", "ssh", "needrestart", "deb-get"];
    b.expect("what is left out isn't", !not.iter().any(|w| has(w)) && topgrade::asks_for_root(&rows).is_none(), &rows);
    let before = calls(&pc);
    b.expect(
        "the list runs none of them",
        !["pipx upgrade", "rustup update", "npm update", "--update ", "my notes"].iter().any(|w| before.contains(w)),
        &before,
    );

    let job = fix.job.clone().expect("a job");
    let mut out = Screen::default();
    let code = job(&pc, &mut out).code;
    let ran = calls(&pc);
    b.expect("it runs what was listed", wanted[..3].iter().all(|w| ran.contains(w)) && ran.contains("my notes"), &ran);
    b.expect("sudo is out of reach", ran.contains("kept away"), &ran);
    b.expect("and nothing else", !not.iter().any(|w| ran.contains(w)), &ran);
    let last = out.0.trim_end().rsplit('\n').next().unwrap_or_default().to_string();
    b.expect("the one that failed has a name", code == ended::FAILED && last.contains("rustup") && !last.contains("pipx"), (code, &last, &out.0));

    fs::write(pc.home.join("works"), "").expect("a file");
    fs::remove_file(pc.home.join(".local/bin/code")).expect("a file");
    let mut out = Screen::default();
    let code = job(&pc, &mut out).code;
    b.expect("then all of them work", code == ended::DONE, (code, &out.0));

    fs::write(pc.home.join("slow"), "").expect("a file");
    calls(&pc);
    let (stop, home) = (fix.stop.clone().expect("a way to stop it"), pc.home.clone());
    let stopping = std::thread::spawn(move || {
        while !fs::read_to_string(home.join("calls")).unwrap_or_default().contains("slow") {
            std::thread::sleep(Duration::from_millis(100));
        }
        stop.stop();
        Instant::now()
    });
    let code = job(&pc, &mut Screen::default()).code;
    let took = stopping.join().expect("a time").elapsed();
    b.expect("it can be stopped", code == ended::STOPPED && took < Duration::from_secs(8), (code, took));
    std::thread::sleep(Duration::from_secs(8));
    let ran = calls(&pc);
    b.expect("nothing of it goes on", !ran.contains("late"), &ran);
    let left = fs::read_dir("/var/tmp").map(|all| all.flatten().filter(|f| f.file_name().to_string_lossy().starts_with("tux-crew.")).count());
    b.expect("nothing stays in /var/tmp", left.as_ref().is_ok_and(|n| *n == 0), &left);

    let text = fs::read_to_string(pc.home.join(".config/topgrade.toml")).unwrap_or_default();
    b.expect("its settings stay as they were", text == SETTINGS, text);
    fs::write(pc.home.join(".config/topgrade.toml"), "[misc]\nno_such_thing = [\n").expect("a file");
    let mut rows: Vec<String> = vec![];
    let code = fix.preview.as_ref().expect("a list")(&pc, &mut rows).code;
    b.expect("with a mistake in them it isn't run", code == ended::HELD && rows.len() > 1, (code, &rows));
}
