// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Encrypted backups with the real restic: on a drive, through SSH where a server is installed, and through rclone.

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crew::copies::Place;
use crew::pc::{Emit, Pc, Stopper};
use crew::sealed::{self, Keep, Sealed, Version};
use crew::secret::Secret;
use crew::step::{Ended, ended};

use crate::bench::{Bench, put, wait_for};
use crate::distro::{UID, USER, account};

const HOME: &str = "/home/alex";
const AS_USER: &str = "encrypted-user";
const DRIVE: &str = "/srv/drive";
const WORDS: &str = "correct horse battery";
const OTHER: &str = "staple in the rain";

pub fn run(b: &mut Bench) {
    account(USER, UID);
    let sh = |words: &str| Command::new("sh").arg("-c").arg(words).status().is_ok_and(|s| s.success());
    b.expect("a drive", sh(&format!("mkdir -p {DRIVE} && chown {USER} {DRIVE}")), DRIVE);
    if sh("command -v sshd") {
        // a server on this PC, which lets the user in with a key
        let ready = sh(&format!(
            "set -e; mkdir -p /run/sshd {HOME}/.ssh; ssh-keygen -A >/dev/null; ssh-keygen -q -t ed25519 -N '' -f {HOME}/.ssh/id_ed25519
             cp {HOME}/.ssh/id_ed25519.pub {HOME}/.ssh/authorized_keys
             printf 'Host nas\\n HostName 127.0.0.1\\n Port 2299\\n StrictHostKeyChecking accept-new\\n' > {HOME}/.ssh/config
             chown -R {USER}: {HOME}/.ssh; chmod 700 {HOME}/.ssh; usermod -p '*' {USER}; chmod go-w {HOME}
             $(command -v sshd) -p 2299 -o ListenAddress=127.0.0.1 -o PidFile=/run/st-sshd.pid"
        ));
        b.expect("a server", ready, "sshd");
    }
    let program = std::env::current_exe().expect("this program");
    let ended = Command::new(program).arg(AS_USER).env("HOME", HOME).env("USER", USER).current_dir(HOME).uid(UID).gid(UID).status();
    b.expect("everything as an ordinary user", ended.as_ref().is_ok_and(|s| s.success()), &ended);
}

/// How something ended, and what stood in the live output.
fn went(pc: &Pc, work: impl FnOnce(&Pc, &mut dyn Emit, &Stopper) -> Ended) -> (i32, String) {
    let mut said: Vec<String> = vec![];
    let end = work(pc, &mut said, &Stopper::default());
    (end.code, format!("{}\n{}", said.join("\n"), end.words.unwrap_or_default()))
}

fn sh(words: &str) -> String {
    let out = Command::new("sh").arg("-c").arg(words).env("LC_ALL", "C").output().expect("a shell");
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

fn words() -> Secret {
    Secret::new(WORDS)
}

/// The one on the list, as it is now.
fn now(pc: &Pc) -> Sealed {
    sealed::load(pc).expect("the list").remove(0)
}

fn save(pc: &Pc) -> (i32, String) {
    went(pc, |pc, emit, stopper| sealed::run(pc, &now(pc), &words(), emit, stopper))
}

fn versions(pc: &Pc) -> Vec<Version> {
    sealed::versions(pc, &now(pc), &words(), &mut vec![], &Stopper::default()).unwrap_or_default()
}

fn attempt(pc: &Pc, all: bool) -> (i32, String) {
    went(pc, |pc, emit, stopper| sealed::try_it(pc, &now(pc), &words(), all, emit, stopper))
}

/// Brings something back, and gives the folder that it is in.
fn back(pc: &Pc, only: &str, name: &str) -> ((i32, String), PathBuf) {
    let to = pc.home.join(name);
    let newest = versions(pc).remove(0);
    (went(pc, |pc, emit, stopper| sealed::restore(pc, &now(pc), &words(), &newest, only, &to, emit, stopper)), to)
}

pub fn as_user(b: &mut Bench) {
    let pc = b.pc.clone();
    println!("{}", sh("restic version; rclone version 2>/dev/null | head -1"));
    let docs = pc.home.join("Documents");
    for folder in ["Documents/deep/er", "Pictures", ".config/rclone"] {
        fs::create_dir_all(pc.home.join(folder)).expect("a new folder");
    }
    put(&docs.join("letter.odt"), "Dear you", 0o644);
    put(&docs.join("deep/er/a [1]*.txt"), "a name with signs", 0o600);
    put(&docs.join("deep/er/a 1.txt"), "a name without them", 0o600);
    put(&docs.join("nothing"), "", 0o644);
    sh("head -c 9M /dev/urandom > ~/Documents/large; ln -s letter.odt ~/Documents/link; echo p > ~/Pictures/p.jpg");
    put(&pc.home.join(".config/rclone/rclone.conf"), "[far]\ntype = alias\nremote = /srv/drive/far\n", 0o600);

    let mut places = vec![("a drive", Place::Folder(sealed::in_folder(Path::new(DRIVE))))];
    if pc.have("rclone") {
        places.push(("a cloud", Place::Cloud("far".into(), "my files".into())));
    }
    if Path::new("/run/st-sshd.pid").exists() {
        places.push(("a computer", Place::Computer("nas".into(), "sealed/pc".into())));
    }
    for (what, place) in places {
        one_place(b, &pc, what, place);
    }
    damaged(b, &pc);
    let seen = sh(&format!("grep -rlF -e '{WORDS}' -e '{OTHER}' ~/.local ~/.cache ~/.config 2>/dev/null"));
    b.expect("the password is in no file but its own", seen.trim() == "/home/alex/.config/tux-crew/backup-passwords.json", &seen);
}

fn one_place(b: &mut Bench, pc: &Pc, what: &str, to: Place) {
    println!("--- {what}");
    let docs = pc.home.join("Documents");
    let new = Sealed {
        id: "1a".into(),
        name: "Papers".into(),
        from: vec![docs.clone()],
        to,
        skip: vec!["*.iso".into()],
        no_caches: true,
        keep: Keep::Long,
        last: None,
        good: None,
        tried: None,
        tidied: 0.0,
        inside: vec![],
    };
    b.expect(&format!("{what}: nothing against it"), new.problem(&[], &[]).is_none(), new.problem(&[], &[]));
    let add = |word: &str| went(pc, |pc, emit, stopper| sealed::add(pc, &new, &Secret::new(word), false, emit, stopper));
    let made = add(WORDS);
    b.expect(&format!("{what}: it is made"), made.0 == ended::DONE && !made.1.contains(WORDS), &made);
    sealed::forget(pc, "1a").expect("the list");
    let made = add(OTHER);
    b.expect(&format!("{what}: one is there, and that isn't its password"), made.0 == ended::LOCKED, &made);
    let made = add(WORDS);
    b.expect(&format!("{what}: and with the right one it is taken over"), made.0 == ended::DONE && sealed::load(pc).unwrap().len() == 1, &made);

    put(&docs.join("much.iso"), "left out", 0o644);
    let first = save(pc);
    b.expect(&format!("{what}: the first version"), first.0 == ended::DONE && versions(pc).len() == 1, (&first, versions(pc)));
    put(&docs.join("letter.odt"), "Dear all", 0o644);
    sealed::change(pc, &Sealed { from: vec![docs.clone(), pc.home.join("Pictures")], ..now(pc) }).expect("the list");
    let second = save(pc);
    let all = versions(pc);
    b.expect(
        &format!("{what}: the second, with one more folder"),
        second.0 == ended::DONE && all.len() == 2 && all.iter().all(|v| v.own),
        (&second, &all),
    );
    b.expect(&format!("{what}: newest first"), all[0].paths.len() == 2 && all[1].paths.len() == 1, &all);
    let wrong = went(pc, |pc, emit, stopper| sealed::run(pc, &now(pc), &Secret::new(OTHER), emit, stopper));
    b.expect(&format!("{what}: another password"), wrong.0 == ended::LOCKED && !wrong.1.contains(OTHER), &wrong);

    let found = went(pc, |pc, emit, stopper| sealed::find(pc, &now(pc), &words(), "LETTER", emit, stopper));
    b.expect(&format!("{what}: a file is found"), found.0 == ended::DONE && found.1.contains("/home/alex/Documents/letter.odt"), &found);
    let found = went(pc, |pc, emit, stopper| sealed::find(pc, &now(pc), &words(), "a [1]*.txt", emit, stopper));
    println!("{}", found.1);
    let found = went(pc, |pc, emit, stopper| sealed::find(pc, &now(pc), &words(), "not there", emit, stopper));
    b.expect(&format!("{what}: one that isn't there"), found.1.contains("No version has a file with this name."), &found);

    let (end, to) = back(pc, "", "all");
    fs::remove_file(docs.join("much.iso")).expect("it was there");
    let differ = sh(
        "all() { (cd \"$1\" && find . -printf '%p %y %l\\n' | sort; find . -type f -exec sha256sum {} + | sort); }; for one in Documents Pictures; do [ \"$(all ~/$one)\" = \"$(all ~/all/$one)\" ] || echo \"$one: $(all ~/$one)\" \"$(all ~/all/$one)\"; done; ls -A ~/all",
    );
    b.expect(&format!("{what}: everything comes back"), end.0 == ended::DONE && differ == "Documents\nPictures\n", (&end, &differ));
    sh(&format!("rm -r '{}'", to.display()));
    let (end, to) = back(pc, "~/Documents/deep/er/a [1]*.txt", "one");
    let there = sh("cd ~/one && find . -type f");
    b.expect(
        &format!("{what}: one file with signs in its name"),
        end.0 == ended::DONE && there.contains("./Documents/deep/er/a [1]*.txt\n"),
        (&end, &there),
    );
    sh(&format!("rm -r '{}'", to.display()));
    let (end, to) = back(pc, "*.txt", "some");
    let there = sh("cd ~/some && find . -type f | sort");
    b.expect(&format!("{what}: a pattern"), end.0 == ended::DONE && there.lines().count() == 2, (&end, &there));
    sh(&format!("rm -r '{}'", to.display()));
    let (end, to) = back(pc, "letter", "none");
    b.expect(&format!("{what}: a name that no file has"), end.0 == ended::FAILED && !to.exists(), &end);

    for all in [false, true] {
        let end = attempt(pc, all);
        let fine =
            end.0 == ended::DONE && end.1.contains("5 files came back and are the same as the ones here.") && now(pc).tried.is_some_and(|t| t.worked);
        b.expect(&format!("{what}: files come back, {}", if all { "with every byte read" } else { "with its lists read" }), fine, &end);
    }
    b.expect(&format!("{what}: nothing of that stays"), !pc.home.join(".cache/tux-crew/trial").exists(), "trial");
    sh("echo changed >> ~/Documents/letter.odt; rm ~/Pictures/p.jpg");
    let end = attempt(pc, false);
    b.expect(&format!("{what}: two that are different now"), end.0 == ended::DONE && end.1.contains("2 more came back whole."), &end);
    sh("echo p > ~/Pictures/p.jpg");

    // what the schedule does
    let step = |pc: &Pc| sealed::step(pc).and_then(|fix| fix.job).map(|job| went(pc, |pc, emit, _| job(pc, emit)));
    let held = step(pc);
    b.expect(&format!("{what}: no password for the schedule"), held.as_ref().is_some_and(|end| end.0 == ended::HELD), &held);
    sealed::remember(pc, "1a", Some(&words())).expect("the passwords");
    let end = step(pc);
    b.expect(&format!("{what}: on the schedule"), end.as_ref().is_some_and(|end| end.0 == ended::DONE) && versions(pc).len() == 3, &end);

    // a file that nobody may read
    put(&docs.join("closed"), "x", 0o000);
    let end = save(pc);
    b.expect(&format!("{what}: without one file"), end.0 == ended::PARTLY && end.1.contains("closed") && versions(pc).len() == 4, &end);
    fs::remove_file(docs.join("closed")).expect("it was there");

    old_ones(b, pc, what);
    interrupted(b, pc, what);
    sealed::forget(pc, "1a").expect("the list");
}

/// The words that the app would use for the place of it.
fn by_hand(pc: &Pc, more: &str) -> String {
    let (place, option) = match now(pc).to {
        Place::Folder(path) => (path.display().to_string(), ""),
        Place::Cloud(who, folder) => (format!("rclone:{who}:{folder}"), ""),
        Place::Computer(who, folder) => (format!("sftp:{who}:{folder}"), ""),
    };
    format!("printf '%s\\n' '{WORDS}' | restic -r '{place}' {option} {more}")
}

/// Versions of a long time: most of them go.
fn old_ones(b: &mut Bench, pc: &Pc, what: &str) {
    for month in ["01", "02", "03"] {
        for day in 1..4 {
            sh(&by_hand(pc, &format!("backup --tag tux-crew-1a --time '2024-{month}-0{day} 10:00:00' ~/Documents/letter.odt")));
        }
    }
    sh(&by_hand(pc, "backup --tag somebody --time '2023-01-01 10:00:00' ~/Documents/letter.odt"));
    let before = versions(pc);
    let other = before.iter().filter(|v| !v.own).count();
    b.expect(&format!("{what}: many versions, one of them of somebody else"), before.len() == 14 && other == 1, before.len());
    sealed::change(pc, &Sealed { keep: Keep::Month, ..now(pc) }).expect("the list");
    let mut all = sealed::load(pc).expect("the list");
    all[0].tidied = 0.0;
    let end = save(pc);
    let after = versions(pc);
    let fine =
        end.0 == ended::DONE && after.iter().filter(|v| v.own).all(|v| v.at > pc.now() - 86400.0) && after.iter().filter(|v| !v.own).count() == 1;
    b.expect(&format!("{what}: the old ones are gone, and the other one stays"), fine, (&end, &after));
    println!("{}", end.1);
}

/// A run that was killed leaves its lock behind.
fn interrupted(b: &mut Bench, pc: &Pc, what: &str) {
    sh("head -c 300M /dev/urandom > ~/Documents/huge");
    // it is waited for here: a process that nobody has asked about is still there for restic
    let mut run = Command::new("sh").arg("-c").arg(by_hand(pc, "backup --tag tux-crew-1a ~/Documents > /dev/null 2>&1")).spawn().expect("a run");
    let started = wait_for(20, || !sh(&by_hand(pc, "list locks --no-lock")).trim().is_empty());
    sh(&format!("pkill -9 -u {UID} -x restic"));
    let _ = run.wait();
    let locks = sh(&by_hand(pc, "list locks --no-lock"));
    println!("started {started}, locks: {locks}");
    fs::remove_file(pc.home.join("Documents/huge")).expect("it was there");
    sealed::change(pc, &Sealed { tidied: 0.0, ..now(pc) }).expect("the list");
    let end = save(pc);
    b.expect(&format!("{what}: a lock that nobody holds any more"), end.0 == ended::DONE, &end);
}

fn damaged(b: &mut Bench, pc: &Pc) {
    let place = sealed::in_folder(Path::new(DRIVE));
    let new = Sealed {
        id: "2b".into(),
        name: "Papers".into(),
        from: vec![pc.home.join("Documents")],
        to: Place::Folder(place.clone()),
        skip: vec![],
        no_caches: true,
        keep: Keep::All,
        last: None,
        good: None,
        tried: None,
        tidied: 0.0,
        inside: vec![],
    };
    let end = went(pc, |pc, emit, stopper| sealed::add(pc, &new, &words(), true, emit, stopper));
    b.expect("another list: it is taken over", end.0 == ended::DONE, &end);
    sh("mkdir ~/Documents/nothing; echo x > ~/Documents/'x [draft.txt'; ln -s Documents ~/Link");
    let end = save(pc);
    b.expect("and saved to", end.0 == ended::DONE, &end);
    let found = went(pc, |pc, emit, stopper| sealed::find(pc, &now(pc), &words(), "~/Link/letter.odt", emit, stopper));
    b.expect("a path through a link is found", found.0 == ended::DONE && found.1.contains("/home/alex/Documents/letter.odt"), &found);
    for (only, file) in [("~/Link/x [draft.txt", "x [draft.txt"), ("x [draft.txt", "x [draft.txt"), ("~/Documents/nothing", "nothing")] {
        let (end, to) = back(pc, only, "part");
        b.expect(&format!("{only} comes back"), end.0 == ended::DONE && to.join("Documents").join(file).exists(), &end);
        sh("rm -r ~/part");
    }
    // the drive is write-protected
    sh(&format!("chmod a-w '{}/locks'", place.display()));
    let end = save(pc);
    b.expect("nothing can be written there", end.0 == ended::FAILED && end.1.contains("Nothing can be written"), &end);
    let (end, _) = back(pc, "letter.odt", "part");
    b.expect("but what is in it can be read", end.0 == ended::DONE && !versions(pc).is_empty(), &end);
    sh(&format!("rm -r ~/part; chmod u+w '{}/locks'", place.display()));
    // a backup that was cancelled can have left one behind that nothing needs, so it is done to all of the large ones
    let data = format!("{}/data", place.display());
    let large = format!("find '{data}' -type f -size +1000k");
    let bytes = "printf XXXXXXXX | dd of=\"$file\" bs=1 seek=100000 conv=notrunc 2>/dev/null";
    sh(&format!("cp -a '{data}' ~/whole; {large} | while read -r file; do chmod u+w \"$file\"; {bytes}; done"));
    let end = attempt(pc, true);
    b.expect("a few other bytes in it: every byte is read, so it is seen", end.0 == ended::FAILED && end.1.contains("The backup is damaged"), &end);
    b.expect("and remembered", now(pc).tried.is_some_and(|t| !t.worked), now(pc).tried);
    let end = attempt(pc, false);
    println!("only its lists are read: {end:?}");
    sh(&format!("{large} | while read -r file; do unlink \"$file\"; done"));
    let end = attempt(pc, false);
    b.expect("a part of it is missing", end.0 == ended::FAILED && end.1.contains("The backup is damaged"), &end);
    let (end, to) = back(pc, "", "rest");
    b.expect("what can be brought back comes back", end.0 == ended::PARTLY && to.join("Documents/letter.odt").exists(), &end);
    sh(&format!("mv '{data}' ~/broken; mv ~/whole '{data}'"));
    let end = attempt(pc, true);
    b.expect("and whole again", end.0 == ended::DONE, &end);

    sh(&format!("mv '{0}' '{0}.away'", place.display()));
    let end = save(pc);
    b.expect("the drive isn't connected", end.0 == ended::FAILED && end.1.contains("connected"), &end);
    b.expect("and nothing was made in its place", !place.exists(), &place);
}
