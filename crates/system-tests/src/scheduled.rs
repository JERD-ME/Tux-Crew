// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! One scheduled run of every admin step, without systemd: real removals and updates. Words: a package that nothing needs, and a protected one that
//! nothing needs. PROTECT is the command that installs the second one. UP is set when there is an update for the package pcm-up.

use std::fs;
use std::path::Path;
use std::process::Command;

use crew::schedule;
use crew::system::System;

use crate::bench::{Bench, put};
use crate::booted::{Place, about, steps};
use crate::distro::{account, installed};

const HERE: Place = Place("tux-crew");

/// As if the last run was so many days ago.
fn run(b: &mut Bench, days: i64) -> (Option<i32>, String) {
    let last = |days: i64| b.pc.now() as i64 - days * 86400;
    fs::write(HERE.file("last"), format!("daily {}\nweekly {1}\nmonthly {1}\n", last(days), last(0))).expect("the times");
    for old in HERE.results() {
        fs::remove_file(old).expect("a result");
    }
    let done = Command::new(HERE.file("helper")).args(["scheduled", "1000"]).env_clear().env("PATH", "/usr/bin:/bin").current_dir("/").output();
    let done = done.expect("the helper");
    print!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    (done.status.code(), HERE.last_result())
}

pub fn run_all(b: &mut Bench) {
    let words = b.words.clone();
    let (leftover, protected) = (words.first().cloned().unwrap_or_default(), words.get(1).cloned().unwrap_or_default());
    account("tester", 1000);
    let name = b.sh(&["id", "-nu", "1000"]);
    fs::create_dir_all(HERE.file("results")).expect("a folder");
    put(&HERE.file("helper"), fs::read(std::env::var("HELPER").unwrap_or_default()).expect("the helper"), 0o755);
    let all: String = schedule::ADMIN.iter().map(|step| format!("step {step} daily\n")).collect();
    put(&HERE.file("plan"), format!("user {name}\ntime 12:00\nweekday 1\nmonthday 1\n{all}"), 0o644);
    put(&HERE.file("keep"), "-\n", 0o600);
    fs::write("/root/.bash_history", "secret\n").expect("a file");
    let pm = System::detect(&b.pc).pm;
    let before = installed(b, pm);

    let (code, result) = run(b, 2);
    println!("{result}");
    b.expect("it ends well", code == Some(0), code);
    let ran = steps(&result);
    b.expect("every step ran, each once", ran.len() == schedule::ADMIN.len() && schedule::ADMIN.iter().all(|s| ran.contains(s)), &ran);
    let end = |step: &str| about(&result, step).lines().find_map(|l| l.strip_prefix("@= ")?.split(' ').next()?.parse::<i32>().ok());
    let bad: Vec<_> = ran.iter().filter(|s| end(s).is_none_or(|code| matches!(code, 1 | 2 | 4) || code > 11)).map(|s| about(&result, s)).collect();
    b.expect("no step failed", bad.is_empty(), &bad);
    b.expect("root's history is gone", !Path::new("/root/.bash_history").exists(), "");
    let after = installed(b, pm);
    let part = about(&result, "unneeded");
    if !leftover.is_empty() {
        b.expect("the leftover package was there", before.contains(&leftover), "");
        b.expect("it was removed, and the result names it", part.contains(&format!("@- {leftover} ")), part);
        b.expect("it is really gone", !after.contains(&leftover), "");
    }
    let lost: Vec<_> = before.difference(&after).filter(|name| !part.contains(&format!("@- {name} "))).collect();
    b.expect("nothing else went without a word", lost.is_empty(), &lost);
    if std::env::var_os("UP").is_some() {
        let part = about(&result, "upgrade");
        b.expect("the update was installed", part.contains("@+ pcm-up 2"), part);
    }
    if !protected.is_empty() {
        let command = std::env::var("PROTECT").unwrap_or_default();
        b.sh(&["sh", "-c", &command]);
        b.expect("the protected package is there", installed(b, pm).contains(&protected), &command);
        let (_, result) = run(b, 2);
        let part = about(&result, "unneeded");
        b.expect(
            "an important package stops the removal",
            part.contains("\n@= 11 ") && !part.contains("@- ") && part.contains("nothing is removed"),
            part,
        );
        b.expect("and the list is in the log", part.lines().any(|l| l.trim().starts_with(&protected)), part);
        b.expect("it is still there", installed(b, pm).contains(&protected), "");
    }
    let (code, result) = run(b, 0);
    b.expect("nothing is due: nothing runs", code == Some(0) && result.is_empty(), (code, result));
}
