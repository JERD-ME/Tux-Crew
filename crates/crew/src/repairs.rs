// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Fixes that start with one button: what the security check found (firewall, SSH, private files), and repairs for Flatpak apps and the
//! software store. Each one exists only where it can work, and says first what it changes.

use std::collections::{BTreeSet, HashMap};
use std::fs::{OpenOptions, Permissions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nix::sys::signal::Signal;

use crate::pc::{Emit, Pc};
use crate::step::{Fix, command, ended, job};
use crate::system::has_systemd;
use crate::tasks::{self, Task};
use crate::text::reason;
use crate::{cleanup, keep, security, tr};

const SYSTEM_FLATPAK: &str = "/var/lib/flatpak";

/// Is there such a unit in the system?
fn unit(pc: &Pc, name: &str) -> bool {
    has_systemd(pc) && pc.run_for(10.0, ["systemctl", "cat", name]).0 == 0
}

// ---------- the security check -----------------------------------------------------

/// Turns on the firewall that is installed. Installing one is left to the user: on some distros that takes a full update first.
pub fn firewall(pc: &Pc) -> Option<Fix> {
    // with both here, the one that has settings: the admin helper chooses the same
    let ufw = pc.have("ufw");
    let name = if pc.have("firewall-cmd") && unit(pc, "firewalld.service") && !(ufw && pc.exists("/etc/ufw/ufw.conf")) {
        "firewalld"
    } else if ufw {
        "ufw"
    } else {
        return None;
    };
    let more = match name {
        "ufw" => tr!("ufw blocks everything that comes in from other computers, also SSH and shared folders, unless one of its rules allows it. "),
        _ => String::new(),
    } + &tr!("To undo it, turn it off again on the page Firewall.");
    let confirm = tr!(
        "This turns on {name}, the firewall that is installed here, now and at every start of the PC.\n\n\
         Your programs can still go online. Other computers can only reach what its rules allow, so sharing files, printers or games from this PC may need a new rule.\n\n{more}",
        name,
        more
    );
    Some(Fix { confirm, ..Fix::admin("firewall-on", tr!("Turn on the firewall"), "") })
}

/// Who is signed in from another computer now.
pub fn guests(pc: &Pc) -> BTreeSet<String> {
    let sessions = pc.run_for(3.0, ["loginctl", "list-sessions", "--no-legend"]).1;
    let ids: Vec<&str> = sessions.lines().filter_map(|line| line.split_whitespace().next()).collect();
    if ids.is_empty() {
        return BTreeSet::new();
    }
    let ask = ["loginctl", "show-session", "-p", "Name", "-p", "Remote", "-p", "RemoteHost"];
    let said = pc.run_for(3.0, ask.iter().chain(&ids)).1;
    let guest = |block: &str| {
        let v: HashMap<&str, &str> = block.lines().filter_map(|line| line.split_once('=')).collect();
        let from = v.get("RemoteHost").filter(|host| !host.is_empty()).map(|host| tr!(" from {remotehost}", remotehost = host));
        (v.get("Remote") == Some(&"yes")).then(|| v.get("Name").unwrap_or(&"Somebody").to_string() + &from.unwrap_or_default())
    };
    said.split("\n\n").filter_map(guest).collect()
}

pub fn ssh() -> Fix {
    // who is signed in is looked up when the button is pressed
    Fix { ask: Some(Arc::new(ssh_question)), ..Fix::admin("ssh-off", tr!("Turn off SSH"), "") }
}

fn ssh_question(pc: &Pc) -> String {
    let now = guests(pc);
    let mut text = tr!("Other computers can't sign in to this PC over SSH any more, now and after a restart.");
    if pc.env("SSH_CONNECTION").is_some() {
        text += &tr!("\n\nYou are using this PC over SSH right now. You may not be able to come back in.");
    } else if !now.is_empty() {
        text += &tr!(
            "\n\nSigned in from another computer right now: {names}. Who is in can stay until they leave, but can't come back.",
            names = now.into_iter().take(5).collect::<Vec<_>>().join(", ")
        );
    }
    text + &tr!(
        "\n\nTo undo it, start sshd (on some systems ssh or dropbear) on the Task Manager page, under Services, and let it start with the PC."
    )
}

/// Takes these rights away. Says what it had before and has now, or nothing when it had none of them. Works on the opened file, so that a link
/// that is put in the way isn't followed.
fn take_away(pc: &Pc, path: &Path, away: u32) -> Result<Option<(u32, u32)>, String> {
    let work = || {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
        Ok((file.metadata()?, file))
    };
    let (m, file) = work().map_err(|e: std::io::Error| reason(&e))?;
    if m.uid() != pc.uid || !(m.is_file() || m.is_dir()) {
        return Err(tr!("it isn't yours"));
    }
    let old = m.mode() & 0o7777;
    let new = old & !away;
    if old == new {
        return Ok(None);
    }
    file.set_permissions(Permissions::from_mode(new)).map_err(|e| reason(&e))?;
    Ok(Some((old, new)))
}

/// Takes the rights of other accounts away, only from these and only if they still have some.
pub fn close_files(pc: &Pc, paths: &[PathBuf], emit: &mut dyn Emit) -> i32 {
    let mut todo: Vec<(PathBuf, u32)> = security::loose_files(pc).into_iter().map(|l| (l.path, 0o077)).filter(|(p, _)| paths.contains(p)).collect();
    if paths.contains(&pc.home) && pc.home.metadata().is_ok_and(|m| m.mode() & 0o002 != 0) {
        todo.push((pc.home.clone(), 0o002));
    }
    close_these(pc, &todo, emit)
}

fn close_these(pc: &Pc, todo: &[(PathBuf, u32)], emit: &mut dyn Emit) -> i32 {
    let mut code = ended::DONE;
    for (path, away) in todo {
        match take_away(pc, path, *away) {
            Ok(None) => {}
            Ok(Some((old, new))) => emit.line(&tr!("{path}: {old:o} now, was {old2:o}", path, old = new, old2 = old)),
            Err(why) => {
                code = ended::FAILED;
                emit.line(&tr!("{path} couldn't be changed: {strerror}", path, strerror = why));
            }
        }
    }
    code
}

/// paths: what the check found, and the home folder itself if every account can change it.
pub fn files(pc: &Pc, paths: Vec<PathBuf>) -> Fix {
    let inside: Vec<&PathBuf> = paths.iter().filter(|p| **p != pc.home).collect();
    let mut parts = vec![];
    if !inside.is_empty() {
        let mut shown = inside.iter().take(12).map(|p| format!("  {}", p.display())).collect::<Vec<_>>().join("\n");
        if inside.len() > 12 {
            shown += &tr!("\n  and {n} more, which \"Details\" lists", n = inside.len() - 12);
        }
        parts.push(tr!("Only your account can read these afterwards:\n{shown}", shown));
    }
    if inside.len() < paths.len() {
        parts.push(tr!("Other accounts can't change your home folder {home} any more. They can still look into it, as before.", home = pc.home));
    }
    parts.push(tr!("Nothing in the files changes. The log notes how each one was before."));
    let act = job(move |pc, emit| close_files(pc, &paths, emit));
    Fix { confirm: parts.join("\n\n"), ..Fix::own("close-files", tr!("Close them to others"), "", act) }
}

// ---------- Flatpak and the software store -----------------------------------------

pub fn flatpak(pc: &Pc) -> Option<Fix> {
    if !pc.have("flatpak") {
        return None;
    }
    let user = pc.env("FLATPAK_USER_DIR").map_or_else(|| pc.data_home().join("flatpak"), PathBuf::from);
    let (own, system) = (user.join("repo").is_dir(), pc.path(SYSTEM_FLATPAK).join("repo").is_dir());
    if !(own || system) {
        return None;
    }
    let note = tr!("When a Flatpak app doesn't start or doesn't update. Your settings in the apps stay");
    Some(Fix {
        root: system,
        // both, if there are apps of both kinds
        job: own.then(|| command(&["flatpak", "repair", "--user"])),
        confirm: tr!(
            "This checks every file of the installed Flatpak apps and downloads again what is damaged. It can take several minutes. What you saved in the apps stays."
        ),
        ..Fix::admin("flatpak-repair", tr!("Repair Flatpak apps"), note)
    })
}

struct Store {
    program: &'static str,
    name: &'static str,
    processes: &'static [&'static str],
    /// Its folder in the cache.
    cache: &'static str,
}
const STORES: [Store; 3] = [
    Store { program: "gnome-software", name: "GNOME Software", processes: &["gnome-software"], cache: "gnome-software" },
    Store { program: "plasma-discover", name: "Discover", processes: &["plasma-discover", "DiscoverNotifier"], cache: "discover" },
    Store { program: "mintinstall", name: "Software Manager", processes: &["mintinstall", "mintinstall.py"], cache: "mintinstall" },
];

fn cache_home(pc: &Pc) -> PathBuf {
    pc.env("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| pc.home.join(".cache"))
}

/// Outside the home folder, or behind a link on the way from there.
fn leads_away(pc: &Pc, folder: &Path) -> bool {
    !folder.starts_with(&pc.home) || folder.ancestors().take_while(|p| *p != pc.home).any(Path::is_symlink)
}

fn is_of(stores: &[&Store], task: &Task) -> bool {
    // the kernel only keeps the first 15 letters
    let short = |name: &str| name.chars().take(15).collect::<String>();
    stores.iter().flat_map(|s| s.processes).any(|name| task.name == *name || short(&task.name) == short(name))
}

/// signal: how a process is told to end.
fn reset(pc: &Pc, stores: &[&Store], emit: &mut dyn Emit, signal: &mut dyn FnMut(&Task, Signal) -> Result<(), String>) -> i32 {
    let folders: Vec<PathBuf> = stores.iter().map(|s| cache_home(pc).join(s.cache)).filter(|f| f.symlink_metadata().is_ok()).collect();
    let never = match keep::guard(pc) {
        Ok(never) => never,
        Err(e) => {
            emit.line(&e.to_string());
            return ended::KEPT;
        }
    };
    // before anything is closed
    for f in &folders {
        if never.near(f) {
            emit.line(&tr!("Nothing was changed: the cache {f} stays, because {stays}, or a part of it is.", f, stays = keep::stays()));
            return ended::KEPT;
        }
        if leads_away(pc, f) {
            emit.line(&tr!(
                "Nothing was changed: the cache {f} is outside your home folder or behind a link, and this app doesn't delete there. Close the store and delete that folder yourself.",
                f
            ));
            return ended::FAILED;
        }
    }
    let mut mine = || tasks::Reader::default().read(pc).into_iter().filter(|t| t.uid == Some(pc.uid) && is_of(stores, t)).collect::<Vec<_>>();
    let (mut rest, mut problem) = tasks::end(pc, &mut mine, false, 5.0, signal);
    if !rest.is_empty() {
        (rest, problem) = tasks::end(pc, &mut mine, true, 5.0, signal); // it hangs, which is why this exists
    }
    if !rest.is_empty() {
        emit.line(&problem.unwrap_or_else(|| tr!("It couldn't be closed.")));
        return ended::FAILED;
    }
    let code = if folders.is_empty() { ended::DONE } else { cleanup::delete(pc, &folders, 0.0, emit) };
    if code == ended::DONE {
        emit.line(&tr!("The store starts fresh the next time you open it. The first start takes longer."));
    }
    code
}

pub fn store(pc: &Pc) -> Option<Fix> {
    let here: Vec<&'static Store> = STORES.iter().filter(|s| pc.have(s.program)).collect();
    if here.is_empty() {
        return None;
    }
    let title = here.iter().map(|s| s.name).collect::<Vec<_>>().join(&tr!(" and "));
    let act = job(move |pc, emit| reset(pc, &here, emit, &mut |task, signal| tasks::send(pc, task, signal)));
    let note = tr!("When it hangs, shows old updates or stays empty. Installed apps stay");
    Some(Fix {
        root: unit(pc, "packagekit.service"),
        confirm: tr!(
            "This closes {title}, also if it hangs, and deletes its cache: lists and pictures that it downloads again. Installed apps and settings stay.\n\n\
             If the store is installing something right now, let it finish first. Its messages about new updates come back when you open it, or after you sign in again.",
            title
        ),
        ..Fix::own("store-reset", tr!("Reset the software store"), note, act)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::{Home, act};
    use std::fs;
    use std::os::unix::fs::symlink;

    /// A PC with these programs and units, that belongs to whoever runs the tests.
    fn with(programs: &'static [&'static str], units: &'static [&'static str]) -> Home {
        let mut home = Home::new();
        home.pc.uid = nix::unistd::geteuid().as_raw();
        home.pc.put("/run/systemd/system/x", "");
        home.pc = home.pc.clone().answers(move |cmd| match cmd {
            ["systemctl", "cat", unit] => Some((i32::from(!units.contains(unit)), String::new())),
            [program, ..] => programs.contains(program).then(|| (0, String::new())),
            [] => None,
        });
        home
    }

    fn allow(path: &Path, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }
    fn mode(path: &Path) -> u32 {
        path.metadata().unwrap().mode() & 0o777
    }

    #[test]
    fn only_a_firewall_that_is_installed() {
        assert!(firewall(&with(&[], &[]).pc).is_none());
        assert!(firewall(&with(&["firewall-cmd"], &[]).pc).is_none());
        let fix = firewall(&with(&["firewall-cmd", "ufw"], &["firewalld.service"]).pc).unwrap();
        assert!(fix.root && fix.confirm.contains("firewalld") && fix.confirm.contains("on the page Firewall"));
        let both = with(&["firewall-cmd", "ufw"], &["firewalld.service"]);
        both.pc.put("/etc/ufw/ufw.conf", "ENABLED=no\n");
        assert!(firewall(&both.pc).unwrap().confirm.contains("This turns on ufw")); // somebody has set it up
        assert!(firewall(&with(&["ufw"], &[]).pc).unwrap().confirm.contains("SSH"));
    }

    #[test]
    fn who_is_connected() {
        const SESSIONS: &str = "Name=alex\nRemote=no\nRemoteHost=\nService=sddm\n\nName=sam\nRemote=yes\nRemoteHost=192.0.2.7\nService=sshd";
        let home = Home::new();
        let fix = ssh();
        assert!(!fix.question(&home.pc).contains("Signed in")); // looked up when the button is pressed, not before
        let pc = home.pc.clone().programs(&[("loginctl list-sessions", 0, "1\n4"), ("loginctl show-session", 0, SESSIONS)]);
        let text = fix.question(&pc);
        assert!(text.contains("sam from 192.0.2.7") && !text.contains("alex"), "{text}");
        let text = fix.question(&pc.with_env("SSH_CONNECTION", "192.0.2.7 1 192.0.2.8 22"));
        assert!(text.contains("You are using this PC over SSH"));
    }

    #[test]
    fn closes_only_what_the_check_found() {
        let home = with(&[], &[]);
        let key = home.put(".ssh/id_test", "-----BEGIN OPENSSH PRIVATE KEY-----\n");
        let public = home.put(".ssh/id_test.pub", "ssh-ed25519 AAAA\n");
        for (path, mode) in [(&key, 0o644), (&public, 0o644), (&home.path(".ssh"), 0o755), (&home.pc.home, 0o755)] {
            allow(path, mode);
        }
        let fix = files(&home.pc, vec![key.clone(), home.path(".ssh")]);
        assert!(!fix.root && fix.confirm.contains(key.to_str().unwrap()));
        let (code, said) = act(&home.pc, &fix);
        assert_eq!((code, mode(&key), mode(&public)), (0, 0o600, 0o644));
        assert!(said.contains(&format!("{}: 600 now, was 644", key.display())), "{said:?}");
        assert_eq!(act(&home.pc, &fix), (0, vec![])); // nothing is left to do
    }

    #[test]
    fn never_follows_a_link_that_was_put_there_meanwhile() {
        let home = with(&[], &[]);
        let target = home.put("target", "x");
        allow(&target, 0o644);
        symlink(&target, home.path("link")).unwrap();
        let mut said = vec![];
        assert_eq!(close_these(&home.pc, &[(home.path("link"), 0o077)], &mut said), 1);
        assert_eq!(mode(&target), 0o644);
        let mut pc = home.pc.clone();
        pc.uid += 1;
        assert_eq!(close_these(&pc, &[(target.clone(), 0o077)], &mut said), 1);
        assert!(said[1].ends_with("target couldn't be changed: it isn't yours"), "{said:?}");
    }

    #[test]
    fn only_what_the_question_named() {
        let home = with(&[], &[]);
        allow(&home.pc.home, 0o755);
        let first = home.put(".netrc", "x");
        allow(&first, 0o644);
        let fix = files(&home.pc, vec![first.clone()]);
        let second = home.put(".git-credentials", "x");
        allow(&second, 0o644);
        allow(&home.pc.home, 0o777);
        assert_eq!(act(&home.pc, &fix).0, 0);
        assert_eq!([mode(&first), mode(&second), mode(&home.pc.home)], [0o600, 0o644, 0o777]);
    }

    #[test]
    fn an_open_home_folder() {
        let home = with(&[], &[]);
        allow(&home.pc.home, 0o777);
        let fix = files(&home.pc, vec![home.pc.home.clone()]);
        assert!(fix.confirm.contains("can still look into it") && !fix.confirm.contains("Only your account can read"));
        assert_eq!(act(&home.pc, &fix).0, 0);
        assert_eq!(mode(&home.pc.home), 0o775);
    }

    #[test]
    fn a_long_list_of_files() {
        let home = with(&[], &[]);
        let fix = files(&home.pc, (0..14).map(|n| home.path(&format!("f{n}"))).collect());
        assert!(fix.confirm.contains("/f11\n  and 2 more, which \"Details\" lists") && !fix.confirm.contains("/f12"));
    }

    #[test]
    fn flatpak_only_where_something_is_installed() {
        assert!(flatpak(&with(&[], &[]).pc).is_none());
        let mut home = with(&["flatpak"], &[]);
        assert!(flatpak(&home.pc).is_none());
        fs::create_dir_all(home.path(".local/share/flatpak/repo")).unwrap();
        let fix = flatpak(&home.pc).unwrap();
        assert!(!fix.root);
        assert_eq!(act(&home.pc.clone().programs(&[("flatpak repair --user", 0, "ran")]), &fix), (0, vec!["ran".to_string()]));
        fs::create_dir_all(home.pc.path("/var/lib/flatpak/repo")).unwrap();
        assert!(flatpak(&home.pc).is_some_and(|f| f.root && f.job.is_some()));
        fs::create_dir_all(home.path("apps/repo")).unwrap();
        fs::remove_dir_all(home.path(".local")).unwrap();
        assert!(flatpak(&home.pc).is_some_and(|f| f.root && f.job.is_none()));
        home.pc = home.pc.clone().with_env("FLATPAK_USER_DIR", home.path("apps"));
        assert!(flatpak(&home.pc).unwrap().job.is_some());
    }

    #[test]
    fn only_the_store_that_is_there() {
        assert!(store(&with(&[], &[]).pc).is_none());
        let fix = store(&with(&["plasma-discover"], &[]).pc).unwrap();
        assert!(!fix.root && fix.confirm.contains("This closes Discover, also if"));
        let fix = store(&with(&["plasma-discover", "mintinstall"], &["packagekit.service"]).pc).unwrap();
        assert!(fix.root && fix.confirm.contains("Discover and Software Manager"));
    }

    /// Runs the step, and takes the process away that it ends. How many it ended, the code, and what was said.
    fn reset_store(home: &Home) -> (usize, i32, Vec<String>) {
        let (mut ended, mut said) = (0, vec![]);
        let code = reset(&home.pc, &[&STORES[0]], &mut said, &mut |task, _| {
            ended += 1;
            fs::remove_dir_all(home.pc.path(format!("/proc/{}", task.pid))).map_err(|e| e.to_string())
        });
        (ended, code, said)
    }

    /// The store of the user, of somebody else, and another program.
    fn running(home: &Home) {
        let me = home.pc.uid;
        for (pid, name, uid) in [(900, "gnome-software", me), (901, "gnome-software", me + 1), (902, "gnome-shell", me)] {
            let zeros = "0 ".repeat(30);
            home.pc.put(&format!("/proc/{pid}/stat"), format!("{pid} ({name}) S 1 {pid} {pid} 0 -1 {zeros}"));
            home.pc.put(&format!("/proc/{pid}/status"), format!("Name:\t{name}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"));
        }
    }

    #[test]
    fn closes_the_store_and_deletes_its_cache_only() {
        let home = with(&["gnome-software"], &[]);
        running(&home);
        for folder in [".cache/gnome-software/a", ".config/gnome-software", ".cache/other"] {
            home.put(&format!("{folder}/f"), "x");
        }
        let (ended, code, said) = reset_store(&home);
        assert_eq!((ended, code), (1, 0), "{said:?}");
        assert!(!home.pc.exists("/proc/900") && home.pc.exists("/proc/901") && home.pc.exists("/proc/902"));
        assert!(said.last().unwrap().contains("starts fresh"));
        assert_eq!(home.files().into_iter().collect::<Vec<_>>(), [".cache/other/f", ".config/gnome-software/f"]);
    }

    #[test]
    fn a_store_that_cannot_be_closed() {
        let home = with(&["gnome-software"], &[]);
        running(&home);
        home.put(".cache/gnome-software/f", "x");
        let clock = crate::pc::Clock::default();
        let pc = home.pc.clone().with_clock(&clock);
        let mut said = vec![];
        assert_eq!(reset(&pc, &[&STORES[0]], &mut said, &mut |_, _| Err("no".into())), 1);
        assert_eq!(said, ["no"]);
        assert!(home.path(".cache/gnome-software/f").exists());
    }

    #[test]
    fn a_cache_that_cant_be_reached_changes_nothing() {
        let mut home = with(&["gnome-software"], &[]);
        running(&home);
        let other = home.pc.path("/other");
        fs::create_dir_all(other.join("gnome-software")).unwrap();
        symlink(&other, home.path(".cache")).unwrap();
        let first = reset_store(&home);
        home.pc = home.pc.clone().with_env("XDG_CACHE_HOME", &other);
        for (ended, code, said) in [first, reset_store(&home)] {
            assert_eq!((ended, code), (0, 1));
            assert!(said.len() == 1 && said[0].starts_with("Nothing was changed"), "{said:?}");
        }
        assert!(other.join("gnome-software").exists());
    }

    #[test]
    fn a_cache_on_the_never_touch_list() {
        let home = with(&["gnome-software"], &[]);
        running(&home);
        home.put(".cache/gnome-software/x", "x");
        home.keep(&[".cache"]);
        assert_eq!(reset_store(&home).1, ended::KEPT);
        home.damage();
        let (ended, code, _) = reset_store(&home);
        assert_eq!((ended, code), (0, ended::KEPT)); // not even closed
    }
}
