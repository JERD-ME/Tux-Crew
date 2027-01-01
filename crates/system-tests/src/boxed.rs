// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Programs in a sandbox with the real Bubblewrap: what they find there, what they don't, and how they end. With an AppImage at /image.AppImage, that
//! one is unpacked and started, too.

use std::fs;
use std::net::TcpListener;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use crew::boxed::{self, Boxed, Windows};
use crew::pc::{Emit, Pc, Stopper};
use crew::step::{Ended, ended};

use crate::bench::{Bench, put, wait_for};
use crate::distro::{UID, USER, account};

const HOME: &str = "/home/alex";
const AS_USER: &str = "sandbox-user";
const IMAGE: &str = "/image.AppImage";

pub fn run(b: &mut Bench) {
    account(USER, UID);
    println!("{}", b.sh(&["bwrap", "--version"]));
    let program = std::env::current_exe().expect("this program");
    let mut command = Command::new(program);
    command.arg(AS_USER).env("HOME", HOME).env("USER", USER).env("API_KEY", "private key").current_dir(HOME).uid(UID).gid(UID);
    let ended = command.status();
    b.expect("everything as an ordinary user", ended.as_ref().is_ok_and(|s| s.success()), &ended);
}

fn went(pc: &Pc, work: impl FnOnce(&Pc, &mut dyn Emit, &Stopper) -> Ended) -> (i32, String) {
    let mut said: Vec<String> = vec![];
    let end = work(pc, &mut said, &Stopper::default());
    (end.code, format!("{}\n{}", said.join("\n"), end.words.unwrap_or_default()))
}

fn listen(pc: &Pc, id: &str) -> (i32, String) {
    went(pc, |pc, emit, stopper| boxed::listen(pc, id, emit, stopper))
}

fn of(id: &str, file: &Path) -> Boxed {
    Boxed {
        id: id.into(),
        name: format!("Tool {id}"),
        file: file.into(),
        words: vec![],
        windows: Windows::None,
        online: false,
        sound: false,
        graphics: false,
        around: false,
        keeps: true,
        reads: vec![],
        writes: vec![],
        unpacked: None,
    }
}

/// Tries what a program would do that wants to know and take everything.
const CURIOUS: &str = r#"#!/bin/bash
say() { echo "$1: $("${@:2}" 2>&1 | tr '\n' ' ')"; }
say who id -un
say number id -u
say home pwd
say homes ls /home
say private cat /home/alex/private /etc/shadow
say top ls /
say variables env
say name uname -n
say processes sh -c 'ls /proc | grep -c "^[0-9]"'
say devices ls /dev
say net sh -c 'cat /proc/net/dev | grep -c :'
say online bash -c "exec 3<>/dev/tcp/127.0.0.1/$1 && head -1 <&3"
say system sh -c 'touch /usr/x; touch /etc/x-y; ls /etc | wc -l'
say sudo sh -c 'grep -E "NoNewPrivs|CapEff" /proc/self/status | tr "\t" " "'
say shared sh -c 'cat /shared/Pictures/p; touch /shared/Pictures/new; echo changed > /shared/Work/w; ls /home/user/Shared'
say around sh -c 'ls /app'
echo kept >> ~/notes; say notes cat notes
"#;

fn answer(said: &str, what: &str) -> String {
    said.lines().find_map(|line| line.strip_prefix(&format!("{what}: "))).unwrap_or("?").trim().to_string()
}

pub fn as_user(b: &mut Bench) {
    let pc = b.pc.clone();
    b.expect("it works here", boxed::why_not(&pc).is_none(), boxed::why_not(&pc));
    for folder in ["Downloads", "Pictures", "Work"] {
        fs::create_dir_all(pc.home.join(folder)).expect("a new folder");
    }
    put(&pc.home.join("private"), "my letters", 0o644);
    put(&pc.home.join("Pictures/p"), "a picture", 0o644);
    put(&pc.home.join("Work/w"), "old", 0o644);
    put(&pc.home.join("Downloads/other"), "other", 0o644);
    let tool = pc.home.join("Downloads/a tool.sh");
    // a download can't run yet
    put(&tool, CURIOUS, 0o644);
    // somebody who listens on this PC
    let door = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = door.local_addr().expect("its number").port().to_string();
    std::thread::spawn(move || door.incoming().flatten().for_each(|mut one| drop(std::io::Write::write_all(&mut one, b"welcome\n"))));

    boxed::add(&pc, Boxed { words: vec![port.clone()], ..of("1a", &tool) }).expect("the list");
    let (code, said) = listen(&pc, "1a");
    println!("{said}");
    let is = |what: &str| answer(&said, what);
    b.expect("it runs", code == ended::DONE, code);
    b.expect("it doesn't know who you are", is("who") == "user" && is("number") == UID.to_string() && is("name") == "sandbox", is("who"));
    b.expect("it has a home folder of its own", is("home") == "/home/user" && is("homes") == "user", is("homes"));
    b.expect("it can't read yours", !said.contains("my letters") && !said.contains("root:"), is("private"));
    b.expect("nor your variables", !said.contains("private key") && !is("variables").contains("alex"), is("variables"));
    b.expect("it sees only its own processes", is("processes").parse().is_ok_and(|n: u32| n < 9), is("processes"));
    b.expect("no drives among the devices", !["sda", "vda", "nvme", "mem", "input"].iter().any(|one| is("devices").contains(one)), is("devices"));
    b.expect("it isn't online", is("net") == "1" && !is("online").contains("welcome"), (is("net"), is("online")));
    b.expect("it can't change the system", is("system").contains("Read-only file system") && !Path::new("/etc/x-y").exists(), is("system"));
    b.expect("nor get more rights", is("sudo").contains("NoNewPrivs: 1") && is("sudo").contains("CapEff: 0000000000000000"), is("sudo"));
    b.expect("no folder of yours", is("shared").contains("No such file") && is("around") == "a tool.sh", (is("shared"), is("around")));
    b.expect(
        "the download still can't run",
        fs::metadata(&tool).is_ok_and(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 == 0),
        "its rights",
    );

    let more = Boxed {
        online: true,
        around: true,
        reads: vec![pc.home.join("Pictures")],
        writes: vec![pc.home.join("Work")],
        ..boxed::find(&pc, "1a").expect("it is on the list")
    };
    let now = || boxed::find(&pc, "1a").expect("it is on the list");
    boxed::change(&pc, &now(), &more).expect("the list");
    let (code, said) = listen(&pc, "1a");
    println!("{said}");
    let is = |what: &str| answer(&said, what);
    b.expect("it gets what was allowed", code == ended::DONE && is("online").contains("welcome") && is("around") == "a tool.sh other", &said);
    let shared = is("shared");
    b.expect("it reads a folder", shared.contains("a picture") && shared.contains("Read-only") && shared.contains("Pictures Work"), &shared);
    b.expect("and changes the other one", fs::read_to_string(pc.home.join("Work/w")).is_ok_and(|text| text == "changed\n"), "Work/w");
    b.expect("nothing new in the first one", fs::read_dir(pc.home.join("Pictures")).unwrap().count() == 1, "Pictures");
    b.expect("its notes stay", is("notes") == "kept kept", is("notes"));
    boxed::change(&pc, &now(), &Boxed { keeps: false, ..more }).expect("the list");
    let (code, said) = listen(&pc, "1a");
    b.expect(
        "or it forgets them",
        code == ended::DONE && answer(&said, "notes") == "kept" && answer(&said, "shared").contains("Pictures Work"),
        &said,
    );
    boxed::empty(&pc, "1a").expect("its folder");
    b.expect("and its folder is empty", !boxed::home(&pc, "1a").exists(), "home");

    ends(b, &pc);
    if Path::new(IMAGE).exists() {
        image(b, &pc);
    }
}

/// Started for itself, and stopped.
fn ends(b: &mut Bench, pc: &Pc) {
    let quiet = pc.home.join("Downloads/quiet");
    put(&quiet, "#!/bin/sh\nsleep 300 &\nsleep 301\n", 0o755);
    let deaf = pc.home.join("Downloads/deaf");
    put(&deaf, "#!/bin/sh\ntrap '' TERM\nsleep 302 &\nwhile :; do sleep 1; done\n", 0o755);
    let short = pc.home.join("Downloads/short");
    put(&short, "#!/bin/sh\necho I need a window >&2\nexit 3\n", 0o755);
    for (id, file) in [("2b", &quiet), ("3c", &deaf)] {
        boxed::add(pc, of(id, file)).expect("the list");
        let end = went(pc, |pc, emit, stopper| boxed::start(pc, id, emit, stopper));
        b.expect(&format!("{id}: it runs for itself"), end.0 == ended::DONE && !boxed::running(pc, id).is_empty() && long_waits() > 0, &end);
        let end = went(pc, |pc, emit, stopper| boxed::start(pc, id, emit, stopper));
        b.expect(&format!("{id}: only once"), end.0 == ended::FAILED && end.1.contains("already"), &end);
        b.expect(&format!("{id}: and it can't be deleted now"), boxed::forget(pc, id).is_err() && boxed::empty(pc, id).is_err(), id);
        let end = went(pc, |pc, emit, _| boxed::stop(pc, id, emit));
        let gone = wait_for(5, || long_waits() == 0);
        b.expect(
            &format!("{id}: stopped, with all that it has started"),
            end.0 == ended::DONE && boxed::running(pc, id).is_empty() && gone,
            (&end, long_waits()),
        );
    }
    boxed::add(pc, of("4d", &short)).expect("the list");
    let end = went(pc, |pc, emit, stopper| boxed::start(pc, "4d", emit, stopper));
    b.expect("one that ends at once", end.0 == ended::FAILED && end.1.contains("ended already"), &end);
    let end = listen(pc, "4d");
    b.expect("and why", end.0 == ended::FAILED && end.1.contains("I need a window") && end.1.contains("code 3"), &end);
    // stopped while this app listens
    let (stopper, other) = (Stopper::default(), pc.clone());
    let hand = stopper.clone();
    let listens = std::thread::spawn(move || boxed::listen(&other, "3c", &mut vec![], &stopper).code);
    let there = wait_for(10, || !boxed::running(pc, "3c").is_empty() && long_waits() > 0);
    hand.stop();
    let code = listens.join().unwrap_or(-1);
    let gone = wait_for(8, || long_waits() == 0 && boxed::running(pc, "3c").is_empty());
    b.expect("stopped while the app listens", there && gone && code == ended::STOPPED, (there, gone, code));
    boxed::forget(pc, "3c").expect("it has ended");
    b.expect("deleted", !boxed::room(pc, "3c").exists() && deaf.exists() && boxed::find(pc, "3c").is_err(), "3c");
}

/// How many of the long waits of these tests are there, in any sandbox.
fn long_waits() -> usize {
    let out = Command::new("sh").arg("-c").arg("cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\\0' ' '").output().expect("a shell");
    String::from_utf8_lossy(&out.stdout).matches("sleep 30").count()
}

/// A real one, which needs no window for its version.
fn image(b: &mut Bench, pc: &Pc) {
    let file = pc.home.join("Downloads/Real.AppImage");
    fs::copy(IMAGE, &file).expect("a copy");
    b.expect("it is an AppImage", boxed::kind(&file) == Ok(boxed::Kind::Image), boxed::kind(&file));
    boxed::add(pc, Boxed { words: vec!["--version".into()], ..of("5e", &file) }).expect("the list");
    let (code, said) = listen(pc, "5e");
    println!("{said}");
    b.expect("it is unpacked and runs", code == ended::DONE && said.contains("It is unpacked now and takes"), (code, &said));
    fs::remove_file(&file).expect("the download");
    let (code, said) = listen(pc, "5e");
    b.expect("also without the download", code == ended::DONE && !said.contains("unpacked"), (code, &said));
    boxed::forget(pc, "5e").expect("the list");
    b.expect("and it is gone", !boxed::room(pc, "5e").exists(), "5e");
}
