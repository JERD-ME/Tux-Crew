// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The whole system goes back to a restore point, in a virtual machine that is laid out as Fedora's installer does it, and that really starts again
//! between these steps. Whoever runs this starts the machine, and installs a newer kernel between "then" and "now".

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crew::goback::{self, State};
use crew::restore;

use crate::bench::{Bench, put};

const NOTES: &str = "/home/goback";
const FILES: [&str; 3] = ["/etc/example.conf", "/var/lib/example", "/root/example"];
const ENTRIES: &str = "/boot/loader/entries";

fn note(name: &str) -> String {
    fs::read_to_string(Path::new(NOTES).join(name)).unwrap_or_default().trim().to_string()
}

fn keep(name: &str, text: &str) {
    fs::create_dir_all(NOTES).expect("a folder");
    fs::write(Path::new(NOTES).join(name), text).expect("a note");
}

fn write_all(text: &str) {
    FILES.iter().for_each(|file| put(Path::new(file), text, 0o644));
}

fn all_say(text: &str) -> bool {
    FILES.iter().all(|file| fs::read_to_string(file).is_ok_and(|found| found == text))
}

/// The start menu: the file of each entry, and what GRUB takes by itself.
fn menu(b: &Bench) -> BTreeMap<String, String> {
    let files = fs::read_dir(ENTRIES).into_iter().flatten().flatten();
    let mut all: BTreeMap<String, String> =
        files.filter_map(|f| Some((f.file_name().into_string().ok()?, fs::read_to_string(f.path()).ok()?))).collect();
    let env = b.sh(&["grub2-editenv", "-", "list"]);
    all.insert("default".into(), env.lines().find_map(|l| l.strip_prefix("saved_entry=")).unwrap_or_default().to_string());
    all
}

fn parts(b: &Bench) -> Vec<String> {
    let said = b.sh(&["btrfs", "subvolume", "list", "/"]);
    said.lines().filter_map(|l| Some(l.split_once(" path ")?.1.to_string())).collect()
}

fn kernel(b: &Bench) -> String {
    b.sh(&["uname", "-r"])
}

fn healthy(b: &mut Bench) {
    let failed = b.sh(&["systemctl", "--failed", "--no-legend", "--plain", "--no-pager"]);
    b.expect("nothing failed at the start", failed.is_empty(), &failed);
    let mounted = ["/", "/home", "/boot", "/boot/efi"].iter().all(|p| !b.sh(&["findmnt", "-no", "SOURCE", p]).is_empty());
    b.expect("all disks are there", mounted, "");
    let guard = b.sh(&["getenforce"]);
    b.expect("SELinux is on", guard == "Enforcing", &guard);
}

/// Restore points can be looked into: each has the file, with the text of its time.
fn points_work(b: &mut Bench, at_least: usize) {
    let found = restore::points(&b.pc);
    let opens = |id: &str| b.ask(&format!("restore-file {id} {}", restore::coded("/etc/fstab")));
    let broken: Vec<_> = found.iter().map(|p| (p.id.clone(), opens(&p.id))).filter(|(_, said)| said.0 != 0).collect();
    b.expect("all restore points came along and can be read", found.len() >= at_least && broken.is_empty(), (found.len(), &broken));
}

pub fn run(b: &mut Bench) {
    let step = b.words.first().cloned().unwrap_or_default();
    match step.as_str() {
        "then" => then(b),
        "now" => now(b),
        "there" => there(b),
        "inside" => inside(b),
        "return" => back_again(b),
        "returned" => returned(b),
        "keep" => finish(b),
        "cut" => cut(b),
        _ => b.expect("a step that is known", false, step),
    }
}

fn then(b: &mut Bench) {
    let can = goback::layout(&b.pc);
    b.expect("this system can go back", can.is_ok(), &can);
    write_all("then\n");
    keep("mine", "then");
    keep("kernel-then", &kernel(b));
    b.sh(&["btrfs", "-q", "subvolume", "create", "/var/lib/machines"]);
    std::os::unix::fs::symlink("/var/lib/nowhere", "/system-update").expect("a link");
    let said = b.ask("restore-point hand");
    fs::remove_file("/system-update").expect("a link");
    let id = restore::points(&b.pc).first().map(|p| p.id.clone()).unwrap_or_default();
    b.expect("a restore point is made", said.0 == 0 && !id.is_empty(), &said);
    keep("point", &id);
}

fn now(b: &mut Bench) {
    healthy(b);
    let (id, old, new) = (note("point"), note("kernel-then"), kernel(b));
    b.expect("a newer kernel runs", old != new && !old.is_empty(), (&old, &new));
    write_all("now\n");
    keep("mine", "now");
    keep("kernel-now", &new);
    b.sh(&["sh", "-c", "useradd -m later; echo user:other | chpasswd; echo 'tmpfs /srv tmpfs defaults 0 0' >>/etc/fstab"]);
    let before = (menu(b), parts(b));

    let said = b.ask(&format!("goback {id}"));
    b.expect("not without the question", said.0 == 4, &said);
    b.sh(&["btrfs", "-q", "subvolume", "create", "/opt/apart"]);
    put(Path::new("/opt/apart/file"), "x", 0o644);
    let said = b.ask(&format!("preview-goback {id}"));
    b.expect("not with a part inside that would stay behind", said.0 == 1 && said.1.concat().contains("/opt/apart"), &said);
    b.sh(&["btrfs", "-q", "subvolume", "delete", "/opt/apart"]);
    let said = b.ask("preview-goback 20200101-000000-hand");
    b.expect("not to one that isn't there", said.0 == 1, &said);

    let said = b.ask(&format!("preview-goback {id}"));
    let want = [format!("kernel {old}"), format!("aside {new}"), "password".into(), "account later".into(), "disks".into()];
    let mut facts = said.1.clone();
    facts.sort_unstable();
    let mut sorted = want.to_vec();
    sorted.sort_unstable();
    b.expect("the question knows what will be different", said.0 == 0 && facts == sorted, &said);
    b.expect("asking has changed nothing", (menu(b), parts(b)) == before, (menu(b), parts(b)));

    let said = b.ask(&format!("goback {id}"));
    println!("{said:#?}");
    let state = goback::state(&b.pc);
    b.expect("it is ready for the next start", said.0 == 0 && matches!(state, State::Waiting(_)), (&said, &state));
    b.expect("the running system hasn't changed", all_say("now\n") && kernel(b) == new, "");
    let said = b.ask(&format!("preview-goback {id}"));
    b.expect("not twice", said.0 == 1, &said);

    let said = b.ask("goback-return");
    let state = goback::state(&b.pc);
    b.expect("it can be called off", said.0 == 0 && state == State::Plain, (&said, &state));
    b.expect("the start menu is as it was", menu(b) == before.0, (menu(b), &before.0));
    let points: Vec<String> = parts(b).into_iter().filter(|p| !p.contains("/.snapshots/")).collect();
    let old_ones: Vec<String> = before.1.into_iter().filter(|p| !p.contains("/.snapshots/")).collect();
    b.expect("nothing is left of it", points == old_ones, (&points, &old_ones));

    b.ask(&format!("preview-goback {id}"));
    let said = b.ask(&format!("goback {id}"));
    b.expect("and then once more", said.0 == 0 && matches!(goback::state(&b.pc), State::Waiting(_)), &said);
    println!("{:#?}", menu(b));
}

fn there(b: &mut Bench) {
    healthy(b);
    let state = goback::state(&b.pc);
    b.expect("the other system is known", matches!(&state, State::After(mark) if mark.point == note("point") && mark.back), &state);
    b.expect("the system is as it was then", all_say("then\n"), "");
    b.expect("your own files are as they were now", note("mine") == "now", note("mine"));
    b.expect("it runs with a kernel of that time", kernel(b) == note("kernel-then"), kernel(b));
    let modules = b.sh(&["sh", "-c", "modinfo -n vfat && lsmod | grep -c vfat"]);
    b.expect("which has its modules", modules.lines().count() == 2, &modules);
    let table = fs::read_to_string("/etc/fstab").unwrap_or_default();
    b.expect("today's disks are mounted", table.contains("tmpfs /srv"), &table);
    b.expect("no update of that time is started", !Path::new("/system-update").is_symlink(), "");
    let account = b.sh(&["sh", "-c", "getent passwd later || echo none; ls -d /home/later"]);
    b.expect("a later account is gone, and its files aren't", account == "none\n/home/later", &account);
    let usable = fs::write("/var/lib/machines/x", "x").and_then(|()| fs::remove_file("/var/lib/machines/x"));
    b.expect("a part that was inside is a real folder", usable.is_ok(), &usable);
    points_work(b, 3);
    let said = b.ask("restore-point auto");
    b.expect("a new restore point can be made", said.0 == 0, &said);
    let said = b.ask(&format!("preview-goback {}", note("point")));
    b.expect("not again while the other one is there", said.0 == 1, &said);
}

fn inside(b: &mut Bench) {
    healthy(b);
    let state = goback::state(&b.pc);
    b.expect("this is the system from before", matches!(state, State::Inside(_)), &state);
    b.expect("with everything in it", all_say("now\n") && kernel(b) == note("kernel-now") && note("mine") == "now", kernel(b));
    let said = b.ask("preview-goback-keep");
    b.expect("it doesn't delete itself", said.0 == 1, &said);
    points_work(b, 3);
}

fn back_again(b: &mut Bench) {
    let was_inside = matches!(goback::state(&b.pc), State::Inside(_));
    let said = b.ask("goback-return");
    let state = goback::state(&b.pc);
    let fits = if was_inside { matches!(state, State::After(_)) } else { matches!(state, State::Waiting(_)) };
    b.expect("the names change once more", said.0 == 0 && fits, (&said, &state));
    println!("{:#?}", menu(b));
}

fn returned(b: &mut Bench) {
    healthy(b);
    let state = goback::state(&b.pc);
    b.expect("the usual system is the one from before again", matches!(&state, State::After(mark) if !mark.back), &state);
    b.expect("with everything in it", all_say("now\n") && kernel(b) == note("kernel-now"), kernel(b));
    points_work(b, 3);
}

fn finish(b: &mut Bench) {
    let State::After(mark) = goback::state(&b.pc) else { return b.expect("there is another system", false, "") };
    let said = b.ask("goback-keep");
    b.expect("not without the question", said.0 == 4, &said);
    let list = b.ask("preview-goback-keep");
    let (old, new) = (note("kernel-then"), note("kernel-now"));
    let wanted: Vec<String> = if mark.back { vec![format!("kernel {new}")] } else { vec![] };
    b.expect("it says which kernels go", list.0 == 0 && list.1 == wanted, &list);
    let said = b.ask("goback-keep");
    println!("{said:#?}");
    b.expect("the other system is deleted", said.0 == 0 && goback::state(&b.pc) == State::Plain, &said);
    let left: Vec<String> = parts(b).into_iter().filter(|p| p.contains(".before-")).collect();
    b.expect("with all that was in it", left.is_empty(), &left);
    let files = |version: &str| b.sh(&["sh", "-c", &format!("ls -A /boot /boot/loader/entries | grep -c '{version}'")]);
    let counts = (files(&old), files(&new));
    b.expect("only kernels that nobody has any more are gone", counts.0 != "0" && (counts.1 == "0") == mark.back, &counts);
    let menu = menu(b);
    b.expect("the start menu knows only this system", menu.keys().all(|k| !k.contains("before")) && !menu["default"].is_empty(), &menu);
    points_work(b, 2);
}

/// Goes back, or on to the other system when there is one. Whoever runs this ends the helper somewhere on the way, and then looks what is there.
fn cut(b: &mut Bench) {
    if goback::state(&b.pc) == State::Plain {
        let id = note("point");
        let said = b.ask(&format!("preview-goback {id}"));
        println!("{said:?}");
        println!("{:?}", b.ask(&format!("goback {id}")));
    } else {
        println!("{:?}", b.ask("goback-return"));
    }
}
