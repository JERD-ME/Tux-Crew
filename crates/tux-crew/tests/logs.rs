// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Logs, with a made-up journal.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use crew::logs::moment;

const STARTS: &str = r#"[{"index":-1,"boot_id":"a","first_entry":1789900000000000},{"index":0,"boot_id":"b","first_entry":1790000000000000}]"#;

fn line(at: i64, name: &str, text: &str, level: u8, more: &str) -> String {
    let time = (1_790_000_000 + at) * 1_000_000;
    format!(
        r#"{{"__REALTIME_TIMESTAMP":"{time}","SYSLOG_IDENTIFIER":"{name}","MESSAGE":"{text}","PRIORITY":"{level}","_PID":"77","_UID":"0"{more}}}"#
    )
}

fn journal() -> Vec<String> {
    let mut all = vec![line(90, "kernel", "usb 1-2: device descriptor read/64, error -71", 3, r#","_TRANSPORT":"kernel""#)];
    let unit = r#","_SYSTEMD_UNIT":"example-sync.service""#;
    all.extend((0..12).map(|n| line(80 - n, "example-sync", r"Couldn't reach the server.\nTrying again later.", 3, unit)));
    all.push(line(20, "example-backup", "The drive is almost full.", 4, ""));
    all
}

struct Bench {
    rig: Rig,
    asked: Arc<Mutex<Vec<String>>>,
    /// Only this start of the PC is left.
    gone: Arc<AtomicBool>,
}

fn bench(wide: f32) -> Bench {
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let hears = asked.clone();
    let gone: Arc<AtomicBool> = Arc::default();
    let is_gone = gone.clone();
    let mut rig = rig_with(
        |pc| {
            pc.put("/usr/bin/journalctl", "");
            pc.answers(move |cmd| {
                if cmd[0] != "journalctl" {
                    return None;
                }
                hears.lock().unwrap().push(cmd.join(" "));
                let gone = is_gone.load(Ordering::SeqCst);
                Some(match () {
                    _ if cmd.contains(&"--list-boots") && gone => (0, r#"[{"index":0,"boot_id":"b","first_entry":1790000000000000}]"#.into()),
                    _ if cmd.contains(&"-1") && gone => (1, "No journal boot entry found from the specified boot offset".into()),
                    _ if cmd.contains(&"--list-boots") => (0, STARTS.into()),
                    _ if cmd.contains(&"--disk-usage") => (0, "Archived and active journals take up 3.9G in the file system.".into()),
                    _ => (0, journal().join("\n")),
                })
            })
        },
        wide,
        900.0,
    );
    rig.app().go_to("LOGS");
    let mut bench = Bench { rig, asked, gone };
    bench.rig.read("3 lines", |lines| lines.len() == 3);
    bench
}

impl Bench {
    fn asked(&self, part: &str) -> bool {
        self.asked.lock().unwrap().iter().any(|cmd| cmd.contains(part))
    }
}

#[test]
fn errors_of_this_start_with_all_that_belongs_to_them() {
    let mut b = bench(1120.0);
    assert!(b.rig.lines()[1].ends_with("example-sync, (12×) Couldn't reach the server."), "{:#?}", b.rig.lines());
    assert!(b.asked("-b 0 -p 3 ") && !b.asked("CMDLINE"));
    assert!(b.rig.sees("14 messages. Your account can't see everything that the system wrote."));
    assert!(!b.rig.can_use("Only this program"));
    b.rig.choose("Couldn't reach");
    assert!(b.rig.sees("Couldn't reach the server.\nTrying again later.\nError, example-sync.service, PID 77. 12 times since "));
    b.rig.picture("logs");
}

#[test]
fn another_start_and_other_messages() {
    let mut b = bench(1120.0);
    b.rig.take("How serious", "All messages");
    b.rig.read("asked", |_| true);
    b.rig.take("From which start", &format!("Start of {}", &moment(1_789_900_000)[..16]));
    b.rig.read("asked", |_| true);
    b.rig.take("Whose messages", "The kernel (dmesg)");
    b.rig.read("the kernel", |lines| lines.len() == 1);
    assert!(b.asked("-b -1 -p 7 -k ") && b.rig.lines()[0].ends_with("error -71"), "{:?}", b.asked);
}

#[test]
fn found_in_the_text_and_saved_as_it_is_shown() {
    let mut b = bench(1120.0);
    b.rig.write("Find in the messages", "DRIVE");
    b.rig.read("one line", |lines| lines.len() == 1 && lines[0].contains("almost full"));
    b.rig.write("Find in the messages", "again later"); // also what stands only below the list
    b.rig.read("another line", |lines| lines.len() == 1 && lines[0].contains("example-sync"));
    b.rig.write("Find in the messages", " ");
    b.rig.read("all", |lines| lines.len() == 3);
    b.rig.choose("almost full");
    b.rig.press("Only this program");
    b.rig.read("only one program", |lines| lines.len() == 1 && lines[0].contains("example-backup"));
    b.rig.press("Only example-backup: show all again");
    b.rig.read("all", |lines| lines.len() == 3);
    // what only stands in the text of others is no reason to be in the list
    assert!(b.rig.lines().iter().any(|l| l.contains("example-backup")));
    b.rig.choose("almost full");
    b.rig.press("Only this program");
    b.rig.read("only one program", |lines| lines.len() == 1);
    let place = b.rig.pc.home.join("messages.txt");
    b.rig.press("Save as a file…");
    b.rig.until("a place can be chosen", |app| !app.sheets.is_empty());
    let home = b.rig.pc.home.display().to_string();
    b.rig.write("Folder", &home);
    b.rig.write("Name", "messages.txt");
    b.rig.until_usable("Save");
    b.rig.press("Save");
    b.rig.until("it is saved", |_| place.exists());
    let text = std::fs::read_to_string(&place).unwrap();
    assert!(text.lines().count() == 1 && text.contains("example-backup[77]: The drive is almost full."), "{text}");
    b.rig.until("the page is back", |app| app.sheets.is_empty());
    assert!(b.rig.sees(&format!("Saved as {}", place.display())));
}

#[test]
fn the_rest_with_the_password() {
    let mut b = bench(1120.0);
    let more = |n: i64| line(95 + n, "sshd", "Failed password for invalid user", 3, "");
    b.rig.helper.say("look-logs 0 3 all", 0, &[&more(0)]);
    b.rig.helper.say("look-logs 0 7 all", 0, &[&more(1), &line(2, "sudo", "alex opened a session", 6, "")]);
    b.rig.press("Show the rest, with your password…");
    b.rig.read("what the helper said", |lines| lines.len() == 1 && lines[0].contains("sshd"));
    assert_eq!(b.rig.helper.asked(), ["look-logs 0 3 all"]);
    assert!(b.rig.sees("1 message.") && !b.rig.sees("can't see everything") && !b.rig.sees("Show the rest"));
    b.rig.take("How serious", "All messages");
    b.rig.read("asked again", |lines| lines.len() == 2);
    assert_eq!(b.rig.helper.asked().last().unwrap(), "look-logs 0 7 all"); // and it stays that way
    b.rig.helper.say("look-logs 0 7 all", 0, &[&more(5)]);
    b.rig.press("Rescan");
    b.rig.read("what the helper says now", |lines| lines.len() == 1);
    assert!(!b.rig.output().contains("Failed password"));
}

#[test]
fn without_the_password_the_list_still_fits_what_was_chosen() {
    let mut b = bench(1120.0);
    b.rig.helper.say("look-logs 0 3 all", 0, &[&line(95, "sshd", "Failed password for invalid user", 3, "")]);
    b.rig.helper.say("look-logs 0 4 all", 1, &["No such luck"]);
    b.rig.press("Show the rest, with your password…");
    b.rig.read("what the helper said", |lines| lines.len() == 1);
    b.rig.take("How serious", "Errors and warnings");
    b.rig.read("what the account sees", |lines| lines.len() == 3);
    assert!(b.rig.sees("No such luck") && b.rig.can_use("Show the rest, with your password…"));
    assert!(b.asked("-b 0 -p 4 "));
}

#[test]
fn nothing_to_read_with() {
    let mut rig = rig_with(|pc| pc, 1120.0, 800.0);
    rig.app().go_to("LOGS");
    rig.until("it has looked", |_| true);
    for _ in 0..200 {
        rig.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(rig.sees("No messages of that kind. Your account can't see everything that the system wrote."));
}

#[test]
fn old_ones_can_be_deleted() {
    let mut b = bench(1120.0);
    b.rig.helper.say("preview-older-logs 1-week and-files", 0, &["/var/log/syslog.1  2 MB"]);
    b.rig.helper.say("older-logs 1-week and-files", 0, &["Vacuuming done, freed 3.1G of archived journals"]);
    b.rig.press("Delete logs…");
    assert!(b.rig.sees("Single messages can't be deleted."));
    b.rig.picture("logs-delete");
    b.rig.take("What to delete", "What is older than a week");
    b.rig.press("Also old text logs in /var/log");
    b.rig.press("Delete…");
    b.rig.asks("Delete old logs?");
    assert!(b.rig.output().contains("The system log takes 3.9G now.\nThe log goes in whole files"));
    assert!(b.rig.output().contains("\nOld text logs in /var/log that the system has put away go, too."));
    assert!(b.rig.output().contains("These files go:\n    /var/log/syslog.1  2 MB"));
    b.rig.answer("n");
    assert_eq!(b.rig.helper.asked(), ["preview-older-logs 1-week and-files"]);
    b.rig.press("Delete logs…"); // what was filled in is still there
    b.rig.press("Delete…");
    b.rig.asks("Delete old logs?");
    b.rig.answer("y");
    b.rig.idle();
    assert_eq!(b.rig.helper.asked()[1..], ["preview-older-logs 1-week and-files", "older-logs 1-week and-files"]);
}

/// What an earlier start has left behind is gone then, and the page doesn't go on showing it.
#[test]
fn the_start_that_was_chosen_is_deleted() {
    let mut b = bench(1120.0);
    b.rig.helper.say("look-logs 0 3 all", 0, &[&line(95, "sshd", "Failed password for invalid user", 3, "")]);
    b.rig.helper.say("look-logs -1 3 all", 0, &[&line(-9000, "sshd", "An old message", 3, "")]);
    b.rig.press("Show the rest, with your password…");
    b.rig.read("what the helper said", |lines| lines.len() == 1);
    b.rig.take("From which start", &format!("Start of {}", &moment(1_789_900_000)[..16]));
    b.rig.read("the start before", |lines| lines.len() == 1 && lines[0].contains("An old message"));
    b.rig.helper.say("look-logs -1 3 all", 1, &["No journal boot entry found"]);
    b.rig.helper.say("preview-older-logs 1-week", 0, &[]);
    b.rig.helper.say("older-logs 1-week", 0, &["Vacuuming done"]);
    b.rig.press("Delete logs…");
    b.rig.take("What to delete", "What is older than a week");
    b.rig.press("Delete…");
    b.rig.asks("Delete old logs?");
    b.gone.store(true, Ordering::SeqCst);
    b.rig.answer("y");
    b.rig.read("this start", |lines| !lines.is_empty() && !lines.iter().any(|line| line.contains("An old message")));
}
