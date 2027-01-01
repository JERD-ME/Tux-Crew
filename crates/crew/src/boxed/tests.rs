// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
use std::os::unix::fs::symlink;
use std::sync::{Arc, Mutex};

use super::*;
use crate::cleanup::made_up::Home;

const fn elf(kind: &[u8; 3], machine: u8) -> [u8; 64] {
    let mut data = [0; 64];
    (data[0], data[1], data[2], data[3], data[4], data[5]) = (0x7f, b'E', b'L', b'F', 2, 1);
    (data[8], data[9], data[10], data[18]) = (kind[0], kind[1], kind[2], machine);
    data
}
const OURS: u8 = MACHINES[0] as u8;
const IMAGE: [u8; 64] = elf(b"AI\x02", OURS);

struct Bench {
    home: Home,
    pc: Pc,
    asked: Arc<Mutex<Vec<Vec<String>>>>,
}

impl Bench {
    /// how: what bwrap answers, by its words.
    fn new(how: impl Fn(&[&str]) -> (i32, String) + Send + Sync + 'static) -> Bench {
        let home = Home::new();
        let asked: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let heard = asked.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            if cmd == [PROGRAM] || cmd == ["have", PROGRAM] {
                return Some((0, String::new())); // is it there?
            }
            if cmd.contains(&PROGRAM) || cmd[0] == "kill" {
                heard.lock().unwrap().push(cmd.iter().map(|w| w.to_string()).collect());
                return Some(how(cmd));
            }
            None
        });
        let pc = pc.errors(|cmd| if cmd[0] == PROGRAM { "bwrap: setting up uid map: Permission denied\n".into() } else { String::new() });
        home.put("Downloads/tool", elf(b"\0\0\0", OURS));
        allow(&home.path("Downloads/tool"));
        for folder in ["bin", "lib"] {
            let link = pc.path(format!("/{folder}"));
            symlink(format!("usr/{folder}"), link).unwrap();
        }
        Bench { home, pc, asked }
    }

    fn fine() -> Bench {
        Bench::new(|_| (0, String::new()))
    }

    fn one(&self) -> Boxed {
        Boxed {
            id: "7a".into(),
            name: "Tool".into(),
            file: self.home.path("Downloads/tool"),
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

    /// The command of this one, after bwrap, and the variables in front of it.
    fn command(&self, b: &Boxed) -> (String, String) {
        let all: Vec<String> = b.command(&self.pc, true).iter().map(|w| w.to_string_lossy().into_owned()).collect();
        let at = all.iter().position(|w| w == PROGRAM).unwrap();
        assert_eq!(all[..2], ["env", "-i"]);
        (all[2..at].join(" "), all[at + 1..].join(" ").replace(&*self.pc.home.to_string_lossy(), "~"))
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap()).iter().map(|one| one.join(" ")).collect()
    }
}

fn allow(file: &Path) {
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
}

fn ended(work: impl FnOnce(&mut dyn Emit, &Stopper) -> Ended) -> (i32, String, Vec<String>) {
    let mut said: Vec<String> = vec![];
    let end = work(&mut said, &Stopper::default());
    (end.code, end.words.unwrap_or_default(), said)
}

#[test]
fn what_a_file_is() {
    let home = Home::new();
    let of = |start: &[u8]| kind(&home.put("x", start));
    assert_eq!(of(&IMAGE), Ok(Kind::Image));
    assert_eq!(of(&elf(b"\0\0\0", MACHINES[1] as u8)), Ok(Kind::Program));
    assert_eq!(of(b"#!/bin/sh\necho hello"), Ok(Kind::Program));
    for (start, words) in [
        (&elf(b"AI\x01", OURS)[..], "first kind"),
        (&elf(b"AI\x02", 243), "another kind of processor"),
        (b"MZ\x90", "Windows"),
        (b"!<arch>\ndebian-binary", "package"),
        (b"\xed\xab\xee\xdb", "package"),
        (b"PK\x03\x04", "Unpack it first"),
        (b"\x1f\x8b\x08", "Unpack it first"),
        (b"hello", "isn't a program"),
        (b"", "isn't a program"),
    ] {
        assert!(of(start).unwrap_err().contains(words), "{words}");
    }
    assert!(kind(&home.path("none")).is_err() && kind(&home.pc.home).is_err());
}

#[test]
fn they_are_remembered() {
    let b = Bench::fine();
    let one = Boxed { words: vec!["--new".into(), "a b".into()], reads: vec![b.home.path("Pictures")], unpacked: Some((5, 7)), ..b.one() };
    let two = Boxed { id: "8".into(), name: "Two".into(), windows: Windows::X11, online: true, keeps: false, ..b.one() };
    add(&b.pc, one.clone()).unwrap();
    add(&b.pc, two.clone()).unwrap();
    assert_eq!(load(&b.pc).unwrap(), [one.clone(), two.clone()]);
    // another program has to be unpacked again
    let new = Boxed { name: "New".into(), unpacked: None, ..one.clone() };
    change(&b.pc, &one, &new).unwrap();
    assert_eq!(find(&b.pc, "7a").unwrap().unpacked, Some((5, 7)));
    // a second change that began with the old one would take the first one back
    assert!(change(&b.pc, &one, &Boxed { online: true, ..one.clone() }).unwrap_err().contains("meanwhile"));
    change(&b.pc, &new, &Boxed { file: "/other".into(), ..new.clone() }).unwrap();
    assert_eq!(find(&b.pc, "7a").unwrap().unpacked, None);
    let mine = b.home.put(".local/share/tux-crew/sandboxes/7a/home/notes", "x");
    // the never-touch list counts here as well
    keep::save(&b.pc, &[keep::folder(&mine)]).unwrap();
    assert!(forget(&b.pc, "7a").unwrap_err().contains("never-touch") && empty(&b.pc, "7a").is_err() && mine.exists());
    keep::save(&b.pc, &[]).unwrap();
    forget(&b.pc, "7a").unwrap();
    assert_eq!((load(&b.pc).unwrap(), mine.exists()), (vec![two], false));
    assert!(change(&b.pc, &one, &one).unwrap_err().contains("any more") && find(&b.pc, "7a").is_err());
    // its number is the name of a folder
    for bad in ["../x", "", "a/b"] {
        let row = fs::read_to_string(file(&b.pc)).unwrap().replace("\"8\"", &format!("\"{bad}\""));
        let other = Bench::fine();
        other.home.put(".config/tux-crew/sandboxes.json", row);
        assert!(load(&other.pc).unwrap_err().contains("damaged"), "{bad}");
    }
}

#[test]
fn what_can_not_be() {
    let b = Bench::fine();
    let good = b.one();
    assert_eq!(good.problem(&b.pc, &[]), None);
    let of = |change: &dyn Fn(&mut Boxed)| {
        let mut one = good.clone();
        change(&mut one);
        one.problem(&b.pc, std::slice::from_ref(&good)).unwrap_or_default()
    };
    assert_eq!(of(&|_| {}), "", "it is the same one");
    assert!(of(&|s| s.id = "8".into()).contains("already"));
    assert!(of(&|s| s.name = " ".into()).contains("name") && of(&|s| s.name = "a\nExec=x".into()).contains("name"));
    assert!(of(&|s| s.file = b.home.put("notes.txt", "hello")).contains("isn't a program"));
    // a sandbox that sees everything is none
    symlink(&b.pc.home, b.home.path("link")).unwrap();
    for folder in [b.pc.home.clone(), b.pc.home.parent().unwrap().into(), "/".into(), b.home.path("link")] {
        assert!(of(&|s| s.reads = vec![folder.clone()]).contains("home folder"), "{}", folder.display());
        assert!(of(&|s| s.writes = vec![folder.clone()]).contains("home folder"));
    }
    let program = b.home.put("program", elf(b"\0\0\0", OURS));
    assert_eq!(of(&|s| s.file = program.clone()), "");
    assert!(of(&|s| (s.file, s.around) = (program.clone(), true)).contains("home folder"));
    // and neither is one that can change what it may
    for folder in [".config", ".config/tux-crew", ".local/share/tux-crew/sandboxes/8/home", ".local"] {
        assert!(of(&|s| s.writes = vec![b.home.path(folder)]).contains("settings of this app"), "{folder}");
    }
    assert!(of(&|s| s.reads = vec!["Pictures".into()]).contains("whole path"));
    // the download can be gone when it is unpacked
    let gone = Boxed { file: b.home.path("gone"), ..good.clone() };
    assert!(gone.problem(&b.pc, &[]).is_some() && Boxed { unpacked: Some((1, 1)), ..gone }.problem(&b.pc, &[]).is_none());
}

#[test]
fn nothing_gets_in_that_nobody_allowed() {
    let b = Bench::fine();
    let mut pc =
        b.pc.clone().with_env("SECRET_KEY", "abc").with_env("LANG", "de_DE.UTF-8").with_env("DISPLAY", ":0").with_env("WAYLAND_DISPLAY", "wayland-1");
    for path in ["/etc/fonts/x", "/etc/shadow", "/etc/resolv.conf", "/tmp/.X11-unix/X0", "/run/user/1000/wayland-1", "/run/user/1000/pulse/native"] {
        pc.put(path, "");
    }
    let runtime = pc.path("/run/user/1000");
    pc = pc.with_env("XDG_RUNTIME_DIR", runtime);
    let b = Bench { pc, ..b };
    let (env, words) = b.command(&b.one());
    assert!(env.contains("LANG=de_DE.UTF-8 ") || env.ends_with("LANG=de_DE.UTF-8"), "{env}");
    assert!(env.contains("HOME=/home/user ") && !env.contains("abc") && !env.contains("DISPLAY") && !env.contains("PULSE"), "{env}");
    assert!(
        words.starts_with("--unshare-all --new-session --hostname sandbox --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib "),
        "{words}"
    );
    assert!(words.contains(" --bind ~/.local/share/tux-crew/sandboxes/7a/home /home/user "));
    assert!(words.ends_with(" --ro-bind ~/Downloads/tool /app/tool --chdir /home/user /app/tool"), "{words}");
    for never in
        ["--share-net", "resolv.conf", "wayland", "X11-unix", "pulse", "/sys", "--dev-bind", "shadow", "--die-with-parent", "/run/dbus", "/bus"]
    {
        assert!(!words.contains(never), "{never}: {words}");
    }
    // the only folder of the user's that it can write to is its own
    let writes = words.matches(" --bind ").count();
    assert_eq!(writes, 1);

    let more = Boxed { online: true, sound: true, windows: Windows::Wayland, keeps: false, words: vec!["--new".into()], ..b.one() };
    let (env, words) = b.command(&more);
    assert!(words.contains(" --share-net --ro-bind-try /etc/resolv.conf /etc/resolv.conf "));
    assert!(words.contains("/run/user/1000/wayland-1 /run/user/") && words.contains("pulse/native") && !words.contains("X11-unix"), "{words}");
    assert!(words.contains(" --tmpfs /home/user ") && words.ends_with(" /app/tool --new") && !words.contains(" --bind "));
    assert!(env.contains("WAYLAND_DISPLAY=wayland-0") && !env.contains(" DISPLAY="), "{env}");
    b.home.put(".local/share/tux-crew/sandboxes/7a/etc/xauthority", "x");
    let (env, words) = b.command(&Boxed { windows: Windows::X11, ..b.one() });
    assert!(
        env.contains(" DISPLAY=:0") && env.contains("XAUTHORITY=/run/user/") && words.contains("sandboxes/7a/etc/xauthority /run/user/"),
        "{env} {words}"
    );
    assert!(words.contains("--ro-bind /tmp/.X11-unix/X0 /tmp/.X11-unix/X0"));
    b.pc.put("/dev/nvidia0", "");
    b.pc.put("/dev/nvidiactl", "");
    b.pc.put("/dev/dri/card0", "");
    b.pc.put("/dev/sda", "");
    let (_, words) = b.command(&Boxed { graphics: true, ..b.one() });
    assert!(words.contains("--dev-bind-try /dev/dri /dev/dri --dev-bind-try /dev/nvidia0 /dev/nvidia0 --dev-bind-try /dev/nvidiactl /dev/nvidiactl --ro-bind-try /sys/bus"), "{words}");
    assert!(!words.contains("sda"));
}

#[test]
fn folders_that_it_may_see() {
    let b = Bench::fine();
    let (one, other) = (b.home.path("Pictures"), PathBuf::from("/mnt/drive/Pictures"));
    let some = Boxed { reads: vec![one, other], writes: vec![b.home.path("Work")], keeps: false, ..b.one() };
    let (_, words) = b.command(&some);
    assert!(words.contains(" --symlink /shared /home/user/Shared "), "{words}");
    assert!(
        words.contains("--ro-bind ~/Pictures /shared/Pictures --ro-bind /mnt/drive/Pictures /shared/Pictures 2 --bind ~/Work /shared/Work"),
        "{words}"
    );
    let some = ["/a/x", "/b/x", "/c/x 2"].map(PathBuf::from).to_vec();
    let there: Vec<String> = places(&Boxed { reads: some, ..b.one() }).into_iter().map(|(_, _, there)| there).collect();
    assert_eq!(there, ["/shared/x", "/shared/x 2", "/shared/x 2 2"]);
    let (_, words) = b.command(&Boxed { around: true, ..b.one() });
    assert!(words.contains("--ro-bind ~/Downloads /app --chdir") && !words.contains("/app/tool /app"), "{words}");
}

#[test]
fn a_program_that_may_not_run_yet() {
    let b = Bench::fine();
    fs::set_permissions(b.home.path("Downloads/tool"), fs::Permissions::from_mode(0o644)).unwrap();
    add(&b.pc, b.one()).unwrap();
    let (code, words, said) = ended(|emit, stopper| listen(&b.pc, "7a", emit, stopper));
    assert_eq!(code, ended::DONE, "{words} {said:?}");
    let copy = room(&b.pc, "7a").join("copy/tool");
    assert_eq!(copy.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    assert!(!may_run(&b.home.path("Downloads/tool")), "nobody has asked for that");
    let asked = b.asked();
    assert!(
        asked[0].starts_with("bwrap --unshare-all ") && asked[1].contains("copy/tool /app/tool --chdir") && asked[1].contains("--die-with-parent"),
        "{asked:?}"
    );
    // who it is isn't told
    let etc = |name: &str| fs::read_to_string(room(&b.pc, "7a").join("etc").join(name)).unwrap();
    assert!(etc("passwd").starts_with("user:x:") && !etc("passwd").contains("alex") && etc("machine-id").trim().len() == 32);
}

/// A program may change the folder in which another one lies that it only sees: it could put a link to somewhere else in its place.
#[test]
fn a_folder_that_became_a_link() {
    let b = Bench::fine();
    for folder in ["Work/data", "private"] {
        fs::create_dir_all(b.home.path(folder)).unwrap();
    }
    symlink(b.home.path("Work"), b.home.path("way")).unwrap();
    add(&b.pc, Boxed { reads: vec![b.home.path("way/data")], ..b.one() }).unwrap();
    assert_eq!(find(&b.pc, "7a").unwrap().reads, [b.home.path("Work/data")], "links are followed once, when it is chosen");
    let go = || ended(|emit, stopper| listen(&b.pc, "7a", emit, stopper));
    assert_eq!(go().0, ended::DONE);
    fs::remove_dir(b.home.path("Work/data")).unwrap();
    symlink(b.home.path("private"), b.home.path("Work/data")).unwrap();
    let (code, words, _) = go();
    assert!(code == ended::FAILED && words.contains("~/Work/data leads to ~/private now"), "{words}");
}

/// In the sandbox, the PC has another name, and the cookies are kept by that.
#[test]
fn cookies_for_the_screen() {
    let entry = |family: u16, words: [&str; 4]| {
        let mut all = family.to_be_bytes().to_vec();
        words.iter().for_each(|word| all.extend([&(word.len() as u16).to_be_bytes()[..], word.as_bytes()].concat()));
        all
    };
    const KIND: &str = "MIT-MAGIC-COOKIE-1";
    let all = [
        entry(256, ["other", "0", KIND, "no"]),
        entry(256, ["pc", "1", KIND, "no"]),
        entry(256, ["pc", "0", KIND, "yes"]),
        entry(0, ["\x01\x02", "0", KIND, "no"]),
        entry(0xffff, ["", "", KIND, "all"]),
    ];
    let found = cookies(&all.concat(), "pc", "0");
    assert_eq!(found, [entry(0xffff, ["", "0", KIND, "yes"]), entry(0xffff, ["", "", KIND, "all"])].concat());
    assert!(cookies(&all[2][..20], "pc", "0").is_empty(), "it was cut off");
    let b = Bench::fine();
    b.pc.put("/proc/sys/kernel/hostname", "pc\n");
    b.pc.put("/tmp/.X11-unix/X0", "");
    b.home.put(".Xauthority", &all[2]);
    let b = Bench { pc: b.pc.clone().with_env("DISPLAY", ":0"), ..b };
    add(&b.pc, Boxed { windows: Windows::X11, ..b.one() }).unwrap();
    assert_eq!(ended(|emit, stopper| listen(&b.pc, "7a", emit, stopper)).0, ended::DONE);
    let own = room(&b.pc, "7a").join("etc/xauthority");
    assert_eq!((fs::read(&own).unwrap(), own.metadata().unwrap().mode() & 0o777), (entry(0xffff, ["", "0", KIND, "yes"]), 0o600));
}

#[test]
fn doors_that_belong_to_the_network() {
    let b = Bench::fine();
    let has = |names: &str| {
        b.pc.put("/proc/net/unix", format!("Num       RefCount Protocol Flags    Type St Inode Path\n{names}"));
        has_open_doors(&b.pc)
    };
    assert!(!has("0: 2 0 10000 1 01 1 /tmp/.X11-unix/X0\n0: 2 0 10000 1 01 2\n"));
    assert!(has("0: 2 0 10000 1 01 1 @/tmp/.X11-unix/X0\n") && has("0: 2 0 10000 1 01 1 @/tmp/dbus-abc\n"));
}

#[test]
fn the_entry_in_the_app_menu_stays_right() {
    let b = Bench::fine();
    let app = b.home.put("Apps/Tux_Crew.AppImage", "x");
    allow(&app);
    let b = Bench { pc: b.pc.clone().with_env("APPIMAGE", &app), ..b };
    add(&b.pc, b.one()).unwrap();
    add_to_menu(&b.pc, &b.one()).unwrap();
    let text = || fs::read_to_string(menu_file(&b.pc, "7a")).unwrap();
    assert!(text().contains("Name=Tool (sandbox)\n") && text().contains("Apps/Tux_Crew.AppImage"));
    change(&b.pc, &b.one(), &Boxed { name: "New".into(), ..b.one() }).unwrap();
    assert!(text().contains("Name=New (sandbox)\n"));
    let moved = b.home.put("Other/Tux_Crew.AppImage", "x");
    allow(&moved);
    let pc = b.pc.clone().with_env("APPIMAGE", &moved);
    renew_menu(&pc, &load(&pc).unwrap());
    assert!(text().contains("Other/Tux_Crew.AppImage"));
    take_from_menu(&pc, "7a").unwrap();
    renew_menu(&pc, &load(&pc).unwrap());
    assert!(!in_menu(&pc, "7a"));
}

/// A bwrap that unpacks an AppImage with these files.
fn unpacks(files: &'static [&'static str], code: i32) -> Bench {
    Bench::new(move |cmd| {
        if cmd.last() == Some(&UNPACK) {
            let at = cmd.iter().position(|w| *w == "/unpacked").unwrap();
            for name in files {
                let file = Path::new(cmd[at - 1]).join(UNPACKED).join(name);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, "x").unwrap();
            }
            return (code, "squashfs-root/AppRun\nsquashfs-root/usr/bin/app\nsomething else".into());
        }
        (0, String::new())
    })
}

#[test]
fn an_appimage_is_unpacked_in_a_sandbox() {
    let b = unpacks(&["AppRun", "usr/bin/app"], 0);
    let file = b.home.put("Downloads/App.AppImage", IMAGE);
    add(&b.pc, Boxed { file: file.clone(), ..b.one() }).unwrap();
    let go = || ended(|emit, stopper| listen(&b.pc, "7a", emit, stopper));
    let (code, words, said) = go();
    assert_eq!(code, ended::DONE, "{words} {said:?}");
    assert!(
        said.iter().any(|line| line.starts_with("It is unpacked now and takes ")) && !said.iter().any(|line| line.contains("squashfs")),
        "{said:?}"
    );
    let asked = b.asked();
    assert!(asked[1].contains("--unshare-all") && asked[1].contains(" --die-with-parent") && !asked[1].contains("--share-net"), "{}", asked[1]);
    assert!(
        asked[1].contains("copy/App.AppImage /image --bind ") && asked[1].ends_with("/new /unpacked --chdir /unpacked /image --appimage-extract")
    );
    assert!(asked[2].contains("7a/program /app --chdir /home/user /app/AppRun"), "{}", asked[2]);
    let room = room(&b.pc, "7a");
    assert!(room.join("program/usr/bin/app").exists() && !room.join("new").exists() && !room.join("copy").exists());
    // once is enough, until there is a newer one
    go();
    assert_eq!(b.asked().len(), 2);
    fs::write(&file, [&IMAGE[..], b"newer"].concat()).unwrap();
    go();
    assert_eq!(b.asked().len(), 3);
    // and it goes on without the download
    fs::remove_file(&file).unwrap();
    assert_eq!((go().0, b.asked().len()), (ended::DONE, 2));
}

/// What an AppImage makes comes from its own code.
#[test]
fn an_appimage_that_makes_a_link() {
    let links_to = |to: &'static str| {
        Bench::new(move |cmd| {
            if cmd.last() == Some(&UNPACK) {
                let new = Path::new(cmd[cmd.iter().position(|w| *w == "/unpacked").unwrap() - 1]);
                fs::create_dir_all(new.join("AppDir")).unwrap();
                fs::write(new.join("AppDir/AppRun"), "x").unwrap();
                symlink(to, new.join(UNPACKED)).unwrap();
                fs::set_permissions(new.join("AppDir"), fs::Permissions::from_mode(0o555)).unwrap();
            }
            (0, String::new())
        })
    };
    let go = |b: &Bench| {
        b.home.put(".local/share/private/AppRun", "x");
        let file = b.home.put("Downloads/App.AppImage", IMAGE);
        add(&b.pc, Boxed { file, ..b.one() }).unwrap();
        let (code, ..) = ended(|emit, stopper| listen(&b.pc, "7a", emit, stopper));
        assert!(!room(&b.pc, "7a").join("new").exists());
        (code, room(&b.pc, "7a").join("program"))
    };
    let b = links_to("AppDir");
    let (code, program) = go(&b);
    assert!(code == ended::DONE && program.symlink_metadata().unwrap().is_dir() && program.join("AppRun").exists());
    // out of there, it isn't followed
    let b = links_to("../../../../private");
    let (code, program) = go(&b);
    assert!(code == ended::FAILED && program.symlink_metadata().is_err());
}

#[test]
fn an_appimage_that_can_not_be_unpacked() {
    let b = unpacks(&[], 1);
    let file = b.home.put("Downloads/App.AppImage", IMAGE);
    allow(&file);
    add(&b.pc, Boxed { file, ..b.one() }).unwrap();
    let (code, words, said) = ended(|emit, stopper| listen(&b.pc, "7a", emit, stopper));
    assert_eq!((code, words.contains("damaged"), b.asked().len()), (ended::FAILED, true, 2));
    assert!(said.contains(&"something else".to_string()));
    assert!(!room(&b.pc, "7a").join("new").exists() && find(&b.pc, "7a").unwrap().unpacked.is_none());
}

#[test]
fn why_it_does_not_start() {
    let b = Bench::fine();
    let go = |b: &Bench, one: Boxed| {
        add(&b.pc, one).unwrap();
        ended(|emit, stopper| listen(&b.pc, "7a", emit, stopper))
    };
    assert!(go(&b, Boxed { reads: vec![b.home.path("Pictures")], ..b.one() }).1.contains("~/Pictures isn't there"));
    let b = Bench::fine();
    assert!(go(&b, Boxed { windows: Windows::Wayland, ..b.one() }).1.contains("no desktop"));
    let b = Bench::fine();
    b.pc.put("/tmp/.X11-unix/X0", "");
    let b = Bench { pc: b.pc.clone().with_env("DISPLAY", ":0"), ..b };
    assert!(go(&b, Boxed { windows: Windows::Wayland, ..b.one() }).1.contains("runs on X11"));
    assert_eq!(b.asked().len(), 1, "only whether it works here at all");

    let b = Bench::new(|_| (1, String::new()));
    assert!(why_not(&b.pc).unwrap().0.contains("uid map: Permission denied"));
    b.pc.put("/proc/sys/user/max_user_namespaces", "0\n");
    assert!(why_not(&b.pc).unwrap().0.contains("user.max_user_namespaces is 0"));
    b.pc.put("/proc/sys/kernel/apparmor_restrict_unprivileged_userns", "1\n");
    assert!(why_not(&b.pc).unwrap().1.contains("bwrap-userns-restrict"));
    assert!(why_not(&b.home.pc).unwrap().0.contains("isn't installed"));
}

#[test]
fn what_runs_and_how_it_is_stopped() {
    let killed: Arc<Mutex<Vec<String>>> = Arc::default();
    let (heard, root) = (killed.clone(), Arc::new(Mutex::new(PathBuf::new())));
    let proc = root.clone();
    let b = Bench::new(move |cmd| {
        heard.lock().unwrap().push(cmd.join(" "));
        if cmd[1] == "-KILL" {
            for pid in &cmd[2..] {
                fs::remove_dir_all(proc.lock().unwrap().join(pid)).unwrap();
            }
        }
        (0, String::new())
    });
    *root.lock().unwrap() = b.pc.path("/proc");
    let b = Bench { pc: b.pc.clone().with_clock(&crate::pc::Clock::default()), ..b };
    let place = room(&b.pc, "7a").join("etc/passwd").display().to_string();
    for (pid, parent, name, line) in [
        (20, 1, "bwrap", format!("bwrap\0--ro-bind\0{place}\0/etc/passwd\0/app/tool\0")),
        (21, 20, "bwrap", format!("bwrap\0--ro-bind\0{place}\0/etc/passwd\0/app/tool\0")),
        (22, 21, "a tool) S 1", "/app/tool\0".into()),
        (23, 22, "helper", "helper\0".into()),
        (30, 1, "bwrap", "bwrap\0--ro-bind\0/usr\0/usr\0".into()),
        (31, 1, "cat", format!("cat\0{place}\0")),
    ] {
        b.pc.put(&format!("/proc/{pid}/comm"), format!("{name}\n"));
        b.pc.put(&format!("/proc/{pid}/stat"), format!("{pid} ({name}) S {parent} 1 1 0"));
        b.pc.put(&format!("/proc/{pid}/cmdline"), line);
    }
    add(&b.pc, b.one()).unwrap();
    assert_eq!(
        all_running(&b.pc)
            .into_iter()
            .map(|(id, mut pids)| (id, {
                pids.sort();
                pids
            }))
            .collect::<Vec<_>>(),
        [("7a".to_string(), vec![20, 21])]
    );
    assert!(empty(&b.pc, "7a").unwrap_err().contains("Stop it first") && forget(&b.pc, "7a").is_err());
    assert!(ended(|emit, stopper| start(&b.pc, "7a", emit, stopper)).1.contains("running already"));
    assert!(ended(|emit, stopper| listen(&b.pc, "7a", emit, stopper)).1.contains("running already"));
    let (code, ..) = ended(|emit, _| stop(&b.pc, "7a", emit));
    assert_eq!(code, ended::DONE);
    let killed = killed.lock().unwrap();
    assert_eq!(killed[0], "kill -TERM 22 23");
    assert!(["kill -KILL 20 21", "kill -KILL 21 20"].contains(&&*killed[1]), "{killed:?}");
    drop(killed);
    assert!(ended(|emit, _| stop(&b.pc, "7a", emit)).1.contains("wasn't running"));
    b.home.put(".local/share/tux-crew/sandboxes/7a/home/notes", "x");
    empty(&b.pc, "7a").unwrap();
    assert!(!home(&b.pc, "7a").exists());
}

#[test]
fn the_words_behind_it() {
    assert_eq!(words_of("--new \"a b\" 'c'").unwrap(), ["--new", "a b", "c"]);
    assert!(words_of("--new \"a").is_err());
    let words = ["--new", "a b", "it's"].map(String::from);
    assert_eq!(words_of(&line_of(&words)).unwrap(), words);
}
