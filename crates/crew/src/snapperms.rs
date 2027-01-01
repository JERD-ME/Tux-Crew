// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What installed Snap apps may reach. Snap calls it connections: an app has plugs, and one that is connected gives it something. The admin helper
//! connects and disconnects them.

use crate::pc::Pc;
use crate::permissions::{App, Level, Permission};
use crate::sandboxes::SNAP;
use crate::step::Fix;
use crate::text::printable;
use crate::tr;
use crate::uninstall::{self, Item};

/// What stands as the installation of such an app.
pub const INSTALLATION: &str = "snap";

pub fn is_snap(app: &App) -> bool {
    app.installation == INSTALLATION
}

/// What an interface of Snap lets an app do: the title, what it means, and how far it goes. None: what every app has or what nobody has to know.
fn meaning(interface: &str) -> Option<(String, String, Level)> {
    use Level::{High, Normal};
    Some(match interface {
        "home" => {
            (tr!("Your home folder"), tr!("Your documents and pictures. Hidden folders, where programs keep their settings, stay closed."), High)
        }
        "removable-media" => (tr!("Other drives"), tr!("Drives and memory sticks that are plugged in."), High),
        "personal-files" => {
            (tr!("Hidden files in your home folder"), tr!("Certain hidden files or folders, such as the settings of another program."), High)
        }
        "system-files" | "system-backup" => (tr!("Files of the system"), tr!("Certain files outside your home folder."), High),
        "camera" => (tr!("Camera"), tr!("Can take pictures and videos at any time."), High),
        "audio-record" => (tr!("Microphone"), tr!("Can record sound at any time."), High),
        "pulseaudio" | "pipewire" => (tr!("Sound and microphone"), tr!("Plays sound and can also record."), High),
        "audio-playback" => (tr!("Sound"), tr!("Can play sound."), Normal),
        "network" => (tr!("Internet"), tr!("Can use the internet and reach devices in your home network."), Normal),
        "network-bind" => (tr!("Wait for connections"), tr!("Other devices in the network can connect to it."), Normal),
        "network-control" | "network-manager" | "firewall-control" => (tr!("Change the network"), tr!("Can change how this PC is connected."), High),
        "x11" => (tr!("Old window system (X11)"), tr!("Can see the windows of other programs and what you type there."), High),
        "password-manager-service" => {
            (tr!("Your saved passwords"), tr!("Can ask your password store, which often gives out what other programs saved there too."), High)
        }
        "ssh-keys" => (tr!("Your SSH keys"), tr!("Can read the keys that sign you in to other computers."), High),
        "gpg-keys" => (tr!("Your GPG keys"), tr!("Can read your keys, and sign and decrypt with them."), High),
        "location-observe" | "location-control" => (tr!("Where you are"), tr!("Can find out where this PC is."), High),
        "bluez" | "bluetooth-control" => (tr!("Bluetooth"), tr!("Can use Bluetooth and its devices."), Normal),
        "joystick" | "device-buttons" => (tr!("Game controllers"), tr!("Can read game controllers."), Normal),
        "raw-usb" | "raw-input" | "raw-volume" | "block-devices" => (tr!("USB devices and other hardware"), tr!("Talks to hardware directly."), High),
        "u2f-devices" => (tr!("Security keys"), tr!("Can use security keys that are plugged in."), Normal),
        "cups" | "cups-control" => (tr!("Printers"), tr!("Can print."), Normal),
        "system-observe" => (tr!("See what runs"), tr!("Can see which programs run on this PC."), Normal),
        "process-control" => (tr!("Stop other programs"), tr!("Can end other programs or change how they run."), High),
        "log-observe" => (tr!("Read the system log"), tr!("Can read what the system and other programs write into the log."), High),
        "mount-observe" | "hardware-observe" | "udisks2" => {
            (tr!("See drives and hardware"), tr!("Can see which drives and which hardware this PC has."), Normal)
        }
        "docker" | "lxd" | "multipass" | "docker-support" | "lxd-support" | "snapd-control" | "classic-support" | "steam-support" => {
            (tr!("Far-reaching rights ({name})", name = interface), tr!("Through this it can do nearly everything on this PC."), High)
        }
        _ => return None,
    })
}

/// The plugs in the answer of "snap connections NAME".
fn permissions(said: &str, name: &str) -> Vec<Permission> {
    let mut found: Vec<Permission> = vec![];
    for line in said.lines().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [interface, plug, slot, ..] = words[..] else { continue };
        let Some(plug) = plug.strip_prefix(name).and_then(|rest| rest.strip_prefix(':')).filter(|p| crew_base::sandboxes::is_plug(p)) else {
            continue;
        };
        let Some((title, about, level)) = meaning(interface.split('[').next().unwrap_or(interface)) else { continue };
        // an app can have several for the same, each for other files
        let title = if plug == interface { title } else { format!("{title} ({plug})") };
        let allowed = slot != "-";
        found.push(Permission { key: plug.into(), title, about, level, allowed, default: allowed, locked: None });
    }
    found.sort_by_key(|p| p.level);
    found
}

/// The key of the one line of an app when nobody knows what it may do.
pub const UNKNOWN: &str = "unknown";

fn one(pc: &Pc, item: &Item) -> App {
    let app = App {
        id: item.key.clone(),
        name: printable(&item.name, 200),
        user_install: false,
        permissions: vec![],
        installation: INSTALLATION.into(),
        mine: false,
    };
    if item.classic || item.devmode {
        let (title, about) =
            (tr!("Everything you can reach"), tr!("This app runs without a sandbox, like a normal package. Snap can't take anything away from it."));
        let all = Permission { key: "classic".into(), title, about, level: Level::High, allowed: true, default: true, locked: Some(String::new()) };
        return App { permissions: vec![all], ..app };
    }
    let (code, out) = pc.run_for(20.0, ["snap", "connections", &item.key]);
    if code != 0 {
        let (title, about) = (tr!("Not known"), tr!("Snap didn't say what this app may do. Read the list again."));
        let none = Permission { key: UNKNOWN.into(), title, about, level: Level::High, allowed: true, default: true, locked: Some(String::new()) };
        return App { permissions: vec![none], ..app };
    }
    App { permissions: permissions(&out, &item.key), ..app }
}

/// None: Snap is there, but it didn't answer.
pub fn apps(pc: &Pc) -> Option<Vec<App>> {
    if !pc.have("snap") {
        return Some(vec![]);
    }
    let said = uninstall::snap_list(pc)?;
    Some(uninstall::snaps(pc, Some(said)).iter().map(|item| one(pc, item)).collect())
}

/// Snap needs parts of AppArmor that not every system has. Without them, an app still reaches some of what was taken from it.
pub fn is_weak(pc: &Pc) -> bool {
    let (code, said) = pc.run_for(20.0, ["snap", "debug", "confinement"]);
    code == 0 && !said.is_empty() && said != "strict"
}

/// Gives something or takes it away. It isn't asked about, since the same switch brings it back.
pub fn change(app: &App, p: &Permission, on: bool) -> Fix {
    let title = if on {
        tr!("Allow {name}: {what}", name = app.name, what = p.title)
    } else {
        tr!("Take from {name}: {what}", name = app.name, what = p.title)
    };
    let fix = Fix::admin(format!("{SNAP} {} {} {}", if on { "allow" } else { "forbid" }, app.id, p.key), title, "");
    Fix { free: true, record: "tool".into(), group: String::new(), ..fix }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_snap_may_reach() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[
            ("snap", 0, ""),
            ("snap list", 0, "Name  Version  Rev  Tracking  Publisher  Notes\ntodo  5.1  7  latest/stable  someone  -\ncode  1.0  3  latest/stable  someone  classic\n"),
            (
                "snap connections todo",
                0,
                "Interface             Plug                Slot                          Notes\naudio-playback        todo:audio-playback  :audio-playback  -\n\
                 camera                todo:camera         -                             -\ncontent[gtk-3-themes]  todo:gtk-3-themes  gtk-common-themes:gtk-3-themes  -\n\
                 personal-files        todo:dot-ssh        :personal-files               manual\ndbus  -  todo:bus  -\n",
            ),
        ]);
        assert_eq!(apps(&Pc::pretend(folder.path()).programs(&[("snap", 1, "")])), None, "it doesn't answer");
        assert_eq!(apps(&Pc::pretend(folder.path())), Some(vec![]), "it isn't there");
        let all = apps(&pc).unwrap();
        assert_eq!(all.iter().map(|a| &a.id[..]).collect::<Vec<_>>(), ["todo", "code"]);
        let short: Vec<(&str, &str, bool)> = all[0].permissions.iter().map(|p| (&p.key[..], &p.title[..], p.allowed)).collect();
        let files = "Hidden files in your home folder (dot-ssh)";
        assert_eq!(short, [("camera", "Camera", false), ("dot-ssh", files, true), ("audio-playback", "Sound", true)]);
        assert!(is_snap(&all[0]) && all[1].permissions[0].locked.is_some() && all[1].permissions[0].title == "Everything you can reach");
        let fix = change(&all[0], &all[0].permissions[0], true);
        assert!(fix.free && fix.root && fix.id == "snap-app allow todo camera" && fix.title == "Allow todo: Camera", "{}", fix.id);
        assert_eq!(change(&all[0], &all[0].permissions[1], false).id, "snap-app forbid todo dot-ssh");
    }
}
