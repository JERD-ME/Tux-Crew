// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Startup.

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use crew::pc::Pc;
use crew::startup;
use egui_kittest::kittest::NodeT;

fn unit(name: &str, began: u64, ready: u64, after: &str, text: &str, ended: u64) -> String {
    let second = |n: u64| n * 100_000; // from tenths
    format!(
        "Id={name}\nDescription={text}\nAfter={after}\nInactiveExitTimestampMonotonic={}\nActiveEnterTimestampMonotonic={}\nActiveExitTimestampMonotonic=0\nInactiveEnterTimestampMonotonic={}\n",
        second(began),
        second(ready),
        second(ended)
    )
}

const MANAGER: &str = "FirmwareTimestampMonotonic=9000000\nLoaderTimestampMonotonic=4000000\nInitRDTimestampMonotonic=1500000\nUserspaceTimestampMonotonic=5500000\nFinishTimestampMonotonic=30000000\n";

fn units() -> String {
    [
        unit("display-manager.service", 240, 254, "network-online.target basic.target", "Login screen", 0),
        unit("network-online.target", 239, 239, "NetworkManager-wait-online.service", "", 0),
        unit("NetworkManager-wait-online.service", 120, 239, "NetworkManager.service basic.target", "Network Manager Wait Online", 0),
        unit("NetworkManager.service", 110, 120, "basic.target", "Network Manager", 0),
        unit("basic.target", 109, 109, "", "", 0),
        unit("snapd.service", 110, 0, "basic.target", "Snap Daemon", 210),
    ]
    .join("\n")
}

/// systemd, as far as this page asks it. Its services and whether they are on can change.
#[derive(Clone, Default)]
struct Systemd {
    services: Arc<Mutex<Vec<(String, bool)>>>,
    refuses: Arc<Mutex<bool>>,
}
impl Systemd {
    fn on(&self, name: &str) -> Option<bool> {
        self.services.lock().unwrap().iter().find(|s| s.0 == name).map(|s| s.1)
    }
    fn answer(&self, cmd: &[&str]) -> Option<(i32, String)> {
        Some((
            0,
            match cmd {
                ["systemctl", "show", "display-manager.service", ..] => "Id=display-manager.service\nActiveEnterTimestampMonotonic=25400000\n".into(),
                ["systemctl", "show", "*", ..] => units(),
                ["systemctl", "show", ..] => MANAGER.into(),
                ["systemctl", "--user", "list-unit-files", ..] => {
                    let all = self.services.lock().unwrap();
                    let row = |(name, on): &(String, bool)| {
                        format!(r#"{{"unit_file": "{name}", "state": "{}"}}"#, if *on { "enabled" } else { "disabled" })
                    };
                    format!("[{}]", all.iter().map(row).collect::<Vec<_>>().join(", "))
                }
                ["systemctl", "--user", what, name] => {
                    if *self.refuses.lock().unwrap() {
                        return Some((1, "Access denied".into()));
                    }
                    self.services.lock().unwrap().iter_mut().filter(|s| s.0 == *name).for_each(|s| s.1 = *what == "enable");
                    String::new()
                }
                _ => return None,
            },
        ))
    }
}

fn app_file(folder: PathBuf, name: &str, more: &str) {
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("{name}.desktop")), format!("[Desktop Entry]\nType=Application\nName={name}\nExec=sh\n{more}")).unwrap();
}

fn mine(pc: &Pc) -> PathBuf {
    startup::places(pc).0
}

fn apps(pc: Pc) -> Pc {
    let (own, system) = startup::places(&pc);
    app_file(own, "Chat & Talk", "Comment=Talks\n");
    app_file(system[0].clone(), "Tool", "");
    app_file(system[0].clone(), "Agent", "NoDisplay=true\n");
    pc
}

fn open(systemd: &Systemd, prepare: impl FnOnce(Pc) -> Pc) -> Rig {
    let there = systemd.clone();
    let mut rig = rig_with(|pc| prepare(pc).answers(move |cmd| there.answer(cmd)), 1120.0, 1000.0);
    rig.app().go_to("STARTUP");
    seen(&mut rig, "Apps that start by themselves");
    rig
}

fn with_systemd(pc: Pc) -> Pc {
    std::fs::create_dir_all(pc.path("/run/systemd/system")).unwrap();
    pc.put("/usr/bin/sh", "");
    pc
}

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..1000 {
        if rig.sees(text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    panic!("never saw {text} among {:?}", rig.buttons());
}

fn ticked(rig: &Rig, name: &str) -> bool {
    use egui_kittest::kittest::Queryable;
    let all = rig.window.query_all_by_label(name);
    let boxes: Vec<_> = all.filter_map(|n| n.accesskit_node().toggled()).collect();
    assert_eq!(boxes.len(), 1, "{name} among {:?}", rig.buttons());
    boxes[0] == egui::accesskit::Toggled::True
}

#[test]
fn where_the_time_went() {
    let mut rig = open(&Systemd::default(), |pc| apps(with_systemd(pc)));
    assert!(rig.sees("The last start took 34.4 s until the login screen appeared."));
    assert!(rig.sees("Firmware (BIOS)") && rig.sees("5.0 s"));
    assert!(rig.sees("Waits until the network is up. Only network drives and a few services need that.") && rig.sees("11.9 s"));
    assert!(!rig.sees("Snap Daemon"), "what nothing waited for is folded away");
    rig.press("1 more took a while, but nothing waited for it, closed");
    assert!(rig.sees("Snap Daemon"));
}

#[test]
fn off_and_on_again() {
    let mut rig = open(&Systemd::default(), |pc| apps(with_systemd(pc)));
    assert!(ticked(&rig, "Chat & Talk") && ticked(&rig, "Tool") && !rig.sees("Agent"));
    let own = mine(&rig.app().bridge.pc);
    let before = std::fs::read(own.join("Chat & Talk.desktop")).unwrap();
    for name in ["Chat & Talk", "Tool"] {
        rig.press(name);
        seen(&mut rig, &format!("{name} no longer starts by itself. It isn't closed now."));
        assert!(!ticked(&rig, name));
    }
    let pc = rig.app().bridge.pc.clone();
    assert!(!startup::entries(&pc).iter().any(|e| e.on && !e.part));
    rig.press("Rescan");
    rig.until("it has looked again", |_| true);
    seen(&mut rig, "The last start took");
    assert!(!rig.sees("no longer starts by itself"));
    for name in ["Chat & Talk", "Tool"] {
        assert!(!ticked(&rig, name), "still in the list, without a tick");
        rig.press(name);
        seen(&mut rig, &format!("{name} starts by itself again from the next login on."));
    }
    assert_eq!(std::fs::read(own.join("Chat & Talk.desktop")).unwrap(), before);
    assert_eq!(std::fs::read_dir(&own).unwrap().count(), 1, "every file is as it was");
    rig.press("1 part of your desktop, closed");
    assert!(
        rig.sees("Agent") && rig.sees("These have no switch, because things break without them.") && !rig.buttons().contains(&"Agent".to_string())
    );
}

#[test]
fn a_failure_is_told_and_the_tick_stays() {
    let mut rig = open(&Systemd::default(), |pc| apps(with_systemd(pc)));
    let own = mine(&rig.app().bridge.pc);
    std::fs::remove_file(own.join("Chat & Talk.desktop")).unwrap();
    rig.press("Chat & Talk");
    seen(&mut rig, "Chat & Talk couldn't be changed: ");
    assert!(ticked(&rig, "Chat & Talk") && rig.can_use("Rescan"));
}

#[test]
fn a_service_that_is_off_is_remembered() {
    let systemd = Systemd::default();
    systemd.services.lock().unwrap().push(("backup.service".into(), true));
    let mut rig = open(&systemd, |pc| {
        let folder = pc.config_home().join("systemd/user");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("backup.service"), "").unwrap();
        with_systemd(pc)
    });
    let remembered = |rig: &mut Rig| rig.app().bridge.settings.or("startup-services-off", "");
    *systemd.refuses.lock().unwrap() = true;
    rig.press("backup");
    seen(&mut rig, "backup couldn't be changed: Access denied");
    assert!(ticked(&rig, "backup") && remembered(&mut rig).is_empty());
    *systemd.refuses.lock().unwrap() = false;
    rig.press("backup");
    seen(&mut rig, "backup no longer starts by itself.");
    assert_eq!((systemd.on("backup.service"), remembered(&mut rig).as_str()), (Some(false), "backup.service"));
    assert!(crew::history::runs(&rig.pc)[0].headline.starts_with("backup no longer starts by itself."));
    assert!(rig.output().contains("systemctl --user disable") && rig.output().contains("Access denied"), "{}", rig.output());
    rig.press("backup");
    seen(&mut rig, "backup starts by itself again");
    assert_eq!((systemd.on("backup.service"), remembered(&mut rig).as_str()), (Some(true), ""));
}

#[test]
fn without_times_the_switches_are_still_there() {
    let mut rig = open(&Systemd::default(), apps);
    seen(&mut rig, "This system doesn't use systemd, so nothing noted how long the start took.");
    assert!(ticked(&rig, "Tool") && !rig.sees("Where the time went"));
}

#[test]
fn nothing_starts_by_itself() {
    let rig = open(&Systemd::default(), with_systemd);
    assert!(rig.sees("None.") && !rig.sees("Ticked: it starts by itself when you log in."));
}

/// Names as long as they are on a real PC.
fn plenty() -> String {
    let mut all = vec![
        unit("display-manager.service", 640, 662, "plymouth-quit.service network-online.target basic.target", "Simple Desktop Display Manager", 0),
        unit("network-online.target", 610, 610, "NetworkManager-wait-online.service", "", 0),
        unit("NetworkManager-wait-online.service", 330, 610, "NetworkManager.service basic.target", "Network Manager Wait Online", 0),
        unit("NetworkManager.service", 300, 330, "dbus-broker.service", "Network Manager", 0),
        unit("dbus-broker.service", 280, 300, "systemd-tmpfiles-setup.service", "D-Bus System Message Bus", 0),
        unit(
            "systemd-tmpfiles-setup.service",
            210,
            280,
            r"dev-disk-by\x2duuid-0f1e2d3c\x2d4b5a\x2d6978\x2d8796\x2da5b4c3d2e1f0.device",
            "Create System Files and Directories",
            0,
        ),
        unit(
            r"dev-disk-by\x2duuid-0f1e2d3c\x2d4b5a\x2d6978\x2d8796\x2da5b4c3d2e1f0.device",
            109,
            210,
            "basic.target",
            "/dev/disk/by-uuid/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0",
            0,
        ),
        unit("basic.target", 109, 109, "", "", 0),
    ];
    for (name, text) in [
        ("plocate-updatedb.service", "Update the plocate database"),
        ("dnf-makecache.service", "dnf makecache"),
        ("fwupd-refresh.service", "Refresh fwupd metadata and update motd"),
        ("sys-devices-pci0000:00-0000:00:03.1-0000:0a:00.0.device", "Samsung SSD 980 PRO with a very long name that goes on 4TB"),
    ] {
        all.push(unit(name, 120, 420, "basic.target", text, 420));
    }
    all.join("\n")
}

#[test]
fn nothing_lies_on_top_of_something_else() {
    let mut rig = rig_with(
        |pc| {
            let pc = with_systemd(pc);
            let own = startup::places(&pc).0;
            for (name, more) in [
                ("Chat & Talk", "Comment=Talks\n"),
                (
                    "KDE Connect Indicator with a name that is longer than most of the others",
                    "Comment=Shows a sign in the panel for each phone that is connected, and lets you send files, links and text to it\n",
                ),
                (
                    "Cloud drive",
                    "Comment=/usr/bin/cloud-drive-client --start-minimized --profile=default --no-update-check --config-folder=/home/someone/.config/cloud-drive-client/profiles/default\n",
                ),
                ("Lighting", ""),
            ] {
                app_file(own.clone(), &name.replace('/', "-"), more);
            }
            pc.answers(|cmd| match cmd {
                ["systemctl", "show", "*", ..] => Some((0, plenty())),
                ["systemctl", "show", "display-manager.service", ..] => {
                    Some((0, "Id=display-manager.service\nActiveEnterTimestampMonotonic=66200000\n".into()))
                }
                _ => Systemd::default().answer(cmd),
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("STARTUP");
    seen(&mut rig, "Apps that start by themselves");
    rig.picture("startup");
}
