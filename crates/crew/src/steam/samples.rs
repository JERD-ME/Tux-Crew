// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A made-up Steam for tests, also for those of the window.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha512};
use tar::{Builder, EntryType, Header};

use super::appinfo::{NEW, OLD, PLAY};
use crate::gametools::ask::PAGES;
use crate::pc::Pc;

/// A table as (name, value), where a value is a text, a number or another table.
pub enum Made<'a> {
    Text(&'a str),
    Number(u32),
    Table(Vec<(&'a str, Made<'a>)>),
}
use Made::{Number, Table, Text};

fn bytes(table: &[(&str, Made)], names: &mut Option<Vec<String>>) -> Vec<u8> {
    let mut all = vec![];
    for (name, value) in table {
        all.push(match value {
            Table(_) => 0,
            Text(_) => 1,
            Number(_) => 2,
        });
        match names {
            Some(names) => {
                let at = names.iter().position(|one| one == name).unwrap_or_else(|| {
                    names.push((*name).into());
                    names.len() - 1
                });
                all.extend((at as u32).to_le_bytes());
            }
            None => all.extend(format!("{name}\0").bytes()),
        }
        match value {
            Table(inside) => all.extend(bytes(inside, names)),
            Text(text) => all.extend(format!("{text}\0").bytes()),
            Number(number) => all.extend(number.to_le_bytes()),
        }
    }
    all.push(8);
    all
}

/// The file as Steam writes it. kind: one of the three.
pub fn appinfo(kind: u32, apps: &[(u32, Vec<(&str, Made)>)]) -> Vec<u8> {
    let mut names = (kind == NEW).then(Vec::new);
    let mut body = vec![];
    for (app, table) in apps {
        let table = bytes(table, &mut names);
        let head = vec![9; if kind == OLD { 40 } else { 60 }];
        body.extend(app.to_le_bytes());
        body.extend(((head.len() + table.len()) as u32).to_le_bytes());
        body.extend(head);
        body.extend(table);
    }
    body.extend(0u32.to_le_bytes());
    let mut all = [kind.to_le_bytes(), 1u32.to_le_bytes()].concat();
    if let Some(names) = names {
        all.extend((16 + body.len() as u64).to_le_bytes());
        all.extend(&body);
        all.extend((names.len() as u32).to_le_bytes());
        all.extend(names.iter().flat_map(|name| format!("{name}\0").into_bytes()));
    } else {
        all.extend(body);
    }
    all
}

pub fn app<'a>(name: &'a str, kind: &'a str, systems: &'a str) -> Vec<(&'a str, Made<'a>)> {
    let common = vec![("name", Text(name)), ("type", Text(kind)), ("oslist", Text(systems)), ("review", Number(7))];
    vec![("appinfo", Table(vec![("appid", Number(1)), ("common", Table(common))]))]
}

/// A game that says where its saves are: root, path, pattern, also below. On Linux, those of the Documents are in ~/.local/share/hats.
pub fn saved_in<'a>(name: &'a str, places: &[(&'a str, &'a str, &'a str, bool)]) -> Vec<(&'a str, Made<'a>)> {
    let mut all = app(name, "Game", "windows,linux");
    let one = |(root, path, pattern, deep): &(&'a str, &'a str, &'a str, bool)| {
        let deep = if *deep { "1" } else { "0" };
        ("0", Table(vec![("root", Text(root)), ("path", Text(path)), ("pattern", Text(pattern)), ("recursive", Text(deep))]))
    };
    let other = vec![("root", Text("WinMyDocuments")), ("os", Text("Linux")), ("useinstead", Text("LinuxXdgDataHome")), ("addpath", Text("hats"))];
    let cloud =
        vec![("quota", Number(1000)), ("savefiles", Table(places.iter().map(one).collect())), ("rootoverrides", Table(vec![("0", Table(other))]))];
    if let Some((_, Table(info))) = all.first_mut() {
        info.push(("ufs", Table(cloud)));
    }
    all
}

fn tool<'a>(id: &'a str, name: &'a str, number: u32, from: &'a str) -> (&'a str, Made<'a>) {
    (id, Table(vec![("appid", Number(number)), ("display_name", Text(name)), ("from_oslist", Text(from)), ("to_oslist", Text("linux"))]))
}

pub fn play<'a>() -> (u32, Vec<(&'a str, Made<'a>)>) {
    let tools = vec![
        tool("proton_experimental", "Proton Experimental", 1_493_710, "windows"),
        tool("proton_10", "Proton 10.0-3", 3_658_110, "windows"),
        tool("steamlinuxruntime_sniper", "Steam Linux Runtime 3.0 (sniper)", 1_628_350, "linux"),
    ];
    (PLAY, vec![("appinfo", Table(vec![("extended", Table(vec![("compat_tools", Table(tools))]))]))])
}

/// number, name, icon, launch options if it has any
pub fn shortcuts(all: &[(u32, &str, &str, Option<&str>)]) -> Vec<u8> {
    let mut file = b"\x00shortcuts\x00".to_vec();
    for (n, (number, name, icon, options)) in all.iter().enumerate() {
        file.extend(format!("\x00{n}\x00\x02appid\x00").bytes());
        file.extend(number.to_le_bytes());
        file.extend(format!("\x01AppName\x00{name}\x00\x01Exe\x00\"/opt/x\"\x00\x01icon\x00{icon}\x00").bytes());
        if let Some(options) = options {
            file.extend(format!("\x01LaunchOptions\x00{options}\x00").bytes());
        }
        file.extend(b"\x02IsHidden\x00\x00\x00\x00\x00\x00tags\x00\x010\x00mine\x00\x08\x08");
    }
    file.extend(b"\x08\x08");
    file
}

pub const HOME: &str = "/home/alex/.local/share/Steam";
/// Two accounts: the first one was signed in last.
pub const ANN: u32 = 1000;
pub const BOB: u32 = 2000;
const LONG: u64 = 76_561_197_960_265_728;

/// A version of Proton that somebody has unpacked.
pub fn unpacked(pc: &Pc, home: &str, name: &str) {
    let file = format!(
        "\"compatibilitytools\"\n{{\n  \"compat_tools\"\n  {{\n    \"{name}\" // Internal name of this tool\n    {{\n      \"install_path\" \".\"\n      \"display_name\" \"{name}\"\n      \"from_oslist\"  \"windows\"\n      \"to_oslist\"    \"linux\"\n    }}\n  }}\n}}\n"
    );
    pc.put(&format!("{home}/compatibilitytools.d/{name}/compatibilitytool.vdf"), file);
    pc.put(&format!("{home}/compatibilitytools.d/{name}/version"), format!("1753462102 {name}\n"));
    if name != super::tinker::TOOL {
        pc.put(&format!("{home}/compatibilitytools.d/{name}/proton"), "");
    }
}

/// Neon Town starts with this from now on.
pub fn starts_with(pc: &Pc, tool: &str) {
    let file = format!("{HOME}/config/config.vdf");
    let text = pc.read(&file).unwrap();
    let from = text.find("\"1091500\"").unwrap();
    let from = from + text[from..].find("\"name\"\t\t\"").unwrap() + "\"name\"\t\t\"".len();
    let to = from + text[from..].find('"').unwrap();
    pc.put(&file, format!("{}{tool}{}", &text[..from], &text[to..]));
}

fn game(pc: &Pc, library: &str, number: u32, name: &str, more: &str) {
    let text = format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"{number}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{name}\"\n{more}}}\n");
    pc.put(&format!("{library}/steamapps/appmanifest_{number}.acf"), text);
    std::fs::create_dir_all(pc.path(format!("{library}/steamapps/common/{name}"))).unwrap();
}

/// A Steam with games on two disks, two accounts and some versions of Proton.
pub fn furnish(pc: &Pc) {
    let done = "\t\"StateFlags\"\t\t\"4\"\n\t\"SizeOnDisk\"\t\t\"5000000000\"\n";
    pc.put(
        &format!("{HOME}/steamapps/libraryfolders.vdf"),
        format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{HOME}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"/mnt/big disk\"\n\t}}\n}}\n"
        )
        .as_bytes(),
    );
    game(pc, HOME, 440, "Hats", done);
    game(pc, "/mnt/big disk", 1_091_500, "Neon Town", done);
    game(pc, "/mnt/big disk", 570, "Arena", "\t\"StateFlags\"\t\t\"1026\"\n");
    game(pc, HOME, 228_980, "Steamworks Common Redistributables", done);
    game(pc, HOME, 1_493_710, "Proton - Experimental", done);
    game(pc, HOME, 1_628_350, "SteamLinuxRuntime_sniper", done);
    pc.put(&format!("{HOME}/steamapps/common/Proton - Experimental/version"), b"1753462102 experimental-10.0-20251201\n");
    pc.put("/mnt/big disk/steamapps/compatdata/1091500/version", b"GE-Proton10-15\n");
    let apps = [
        (440, app("Hats", "Game", "windows,linux")),
        (1_091_500, app("Neon Town", "Game", "windows")),
        (1_628_350, app("Steam Linux Runtime 3.0 (sniper)", "Tool", "linux")),
        play(),
    ];
    pc.put(&format!("{HOME}/appcache/appinfo.vdf"), appinfo(NEW, &apps));
    unpacked(pc, HOME, "GE-Proton9-20");
    unpacked(pc, HOME, "GE-Proton10-9");
    unpacked(pc, HOME, "GE-Proton10-15");
    let users = format!(
        "\"users\"\n{{\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"ann\"\n\t\t\"PersonaName\"\t\t\"Ann\"\n\t\t\"MostRecent\"\t\t\"1\"\n\t}}\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"bob\"\n\t\t\"MostRecent\"\t\t\"0\"\n\t}}\n}}\n",
        LONG + u64::from(ANN),
        LONG + u64::from(BOB)
    );
    pc.put(&format!("{HOME}/config/loginusers.vdf"), users.as_bytes());
    let local = |hats: &str| {
        format!(
            "\"UserLocalConfigStore\"\n{{\n\t\"friends\"\n\t{{\n\t\t\"1\"\t\t\"Zoe\"\n\t}}\n\t\"Software\"\n\t{{\n\t\t\"Valve\"\n\t\t{{\n\t\t\t\"Steam\"\n\t\t\t{{\n\t\t\t\t\"apps\"\n\t\t\t\t{{\n\t\t\t\t\t\"440\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"1700000000\"\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{hats}\"\n\t\t\t\t\t}}\n\t\t\t\t}}\n\t\t\t}}\n\t\t}}\n\t}}\n}}\n"
        )
    };
    pc.put(&format!("{HOME}/userdata/{ANN}/config/localconfig.vdf"), local("-novid").as_bytes());
    pc.put(&format!("{HOME}/userdata/{BOB}/config/localconfig.vdf"), local("").as_bytes());
    pc.put(&format!("{HOME}/userdata/{ANN}/config/shortcuts.vdf"), shortcuts(&[(3_000_000_001, "My Emulator", "/opt/emu.png", Some("-f"))]));
    let config = "\"InstallConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"CompatToolMapping\"\n\t\t\t\t{\n\t\t\t\t\t\"0\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"name\"\t\t\"proton_10\"\n\t\t\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\t\t\"priority\"\t\t\"75\"\n\t\t\t\t\t}\n\t\t\t\t\t\"1091500\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"name\"\t\t\"GE-Proton9-20\"\n\t\t\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\t\t\"priority\"\t\t\"250\"\n\t\t\t\t\t}\n\t\t\t\t\t\"440\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"name\"\t\t\"proton_10\"\n\t\t\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\t\t\"priority\"\t\t\"85\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t\t\"SentryFile\"\t\t\"keep\"\n\t\t\t}\n\t\t}\n\t}\n}\n";
    pc.put(&format!("{HOME}/config/config.vdf"), config.as_bytes());
}

pub fn process(pc: &Pc, pid: i32, name: &str, line: &[&str], more: &str) {
    pc.put(&format!("/proc/{pid}/status"), format!("Name:\t{name}\nState:\tS (sleeping)\nUid:\t{0}\t{0}\t{0}\t{0}\n{more}", pc.uid));
    pc.put(&format!("/proc/{pid}/cmdline"), line.join("\0") + "\0");
    pc.put(&format!("/proc/{pid}/cgroup"), "0::/user.slice/app.slice/app-steam@autostart.service\n");
}

// ---------- gamescope ----------

/// What a newer gamescope says about its options, in its own way of writing that.
pub const NEWER: &str = "\x1b[0;37m[gamescope] \x1b[0mconsole: gamescope version 3.17.4 (gcc 16.2.1)
usage: gamescope [options...] -- [command...]

Options:
  --help                         show help
  -W, --output-width             width
  -H, --output-height            height
  -w, --nested-width             width of the game
  -h, --nested-height            height of the game
  -r, --nested-refresh           refresh rate
  -S, --scaler                   how to scale (auto, integer, fit, fill, stretch)
  -F, --filter                   filter for that (linear, nearest, fsr, nis, pixel, sgsr)
                                     fsr => FidelityFX
  --sharpness, --fsr-sharpness   from 0 (max) to 20 (min)
  --expose-wayland               for clients that speak it
  -s, --mouse-sensitivity        faster or slower
  --backend                      select one
                                     sdl => use SDL
  --cursor                       a picture
  --rt                           realtime
  -e, --steam                    integration
  --hdr-enabled                  HDR
                                 If this is not set, --nested is only a word.
  --mangoapp                     the overlay
  --adaptive-sync                variable refresh rate

Nested mode options:
  -o, --nested-unfocused-refresh refresh rate without the focus
  -b, --borderless               no frame
  -f, --fullscreen               the whole display
  -g, --grab                     the keyboard
  --force-grab-cursor            relative mouse
  --display-index                one of the displays

Debug options:
  --force-composition            no direct scan-out

Keyboard shortcuts:
  Super + F                      toggle fullscreen
";

/// The same PC with a display of 2560x1440, and a gamescope that says this about its options. It has no other programs.
pub fn scoped(pc: Pc, help: &str) -> Pc {
    for (file, text) in [("status", "connected\n"), ("enabled", "enabled\n"), ("modes", "2560x1440\n1920x1080\n")] {
        pc.put(&format!("/sys/class/drm/card1-DP-1/{file}"), text);
    }
    let help = help.to_string();
    pc.answers(|cmd| (cmd[0] == "gamescope").then(|| (0, String::new())))
        .errors(move |cmd| if cmd == ["gamescope", "--help"] { help.clone() } else { String::new() })
}

// ---------- the pages of gaming tools ----------

/// Something in an archive.
pub enum Packed<'a> {
    File(&'a str, u32),
    Folder,
    Link(&'a str),
    Hard(&'a str),
    Pipe,
}
/// An archive as it comes from GitHub. Names are written as they are, also bad ones.
pub fn archive_of(all: &[(&str, Packed)]) -> Vec<u8> {
    let mut packed = GzEncoder::new(vec![], Compression::fast());
    packed.write_all(&tar_of(all)).unwrap();
    packed.finish().unwrap()
}

/// The same without being packed.
pub fn tar_of(all: &[(&str, Packed)]) -> Vec<u8> {
    let mut builder = Builder::new(vec![]);
    for (name, what) in all {
        let mut head = Header::new_gnu();
        head.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        head.set_mtime(1_700_000_000);
        let (kind, text, mode, target) = match what {
            Packed::File(text, mode) => (EntryType::Regular, *text, *mode, ""),
            Packed::Folder => (EntryType::Directory, "", 0o755, ""),
            Packed::Link(to) => (EntryType::Symlink, "", 0o777, *to),
            Packed::Hard(to) => (EntryType::Link, "", 0o644, *to),
            Packed::Pipe => (EntryType::Fifo, "", 0o644, ""),
        };
        head.set_entry_type(kind);
        head.set_mode(mode);
        head.set_size(text.len() as u64);
        head.as_old_mut().linkname[..target.len()].copy_from_slice(target.as_bytes());
        head.set_cksum();
        builder.append(&head, text.as_bytes()).unwrap();
    }
    builder.into_inner().unwrap()
}

/// What a good version of GE-Proton looks like. tag: what it calls itself.
pub fn good(top: &str, tag: &str) -> Vec<u8> {
    let tool = format!(
        "\"compatibilitytools\" {{ \"compat_tools\" {{ \"{top}\" {{ \"install_path\" \".\" \"display_name\" \"{tag}\" \"from_oslist\" \"windows\" \"to_oslist\" \"linux\" }} }} }}"
    );
    let name = |rest: &str| format!("{top}/{rest}");
    archive_of(&[
        (&name(""), Packed::Folder),
        (&name("compatibilitytool.vdf"), Packed::File(&tool, 0o644)),
        (&name("proton"), Packed::File("#!/usr/bin/env python3\n", 0o4755)),
        (&name("version"), Packed::File(&format!("1753462102 {tag}\n"), 0o644)),
        (&name("files/bin/wine"), Packed::File("ELF", 0o755)),
        (&name("files/bin/wine64"), Packed::Hard(&name("files/bin/wine"))),
        (&name("files/lib64"), Packed::Link("lib")),
        (&name("files/share/default_pfx/dosdevices/z:"), Packed::Link("/")),
    ])
}

pub fn sum(of: &[u8]) -> String {
    Sha512::digest(of).iter().map(|b| format!("{b:02x}")).collect()
}

const GE: &str = "GloriousEggroll/proton-ge-custom";

/// For an address that has no time to answer.
pub const BUSY: &[u8] = b"busy";

/// Made-up pages of the projects on this PC. Nothing goes online.
pub struct GitHub {
    pub base: String,
    pub says: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// The whole questions, in their order.
    pub asked: Arc<Mutex<Vec<String>>>,
}

impl Default for GitHub {
    fn default() -> Self {
        let says = Arc::new(Mutex::new(HashMap::<String, Vec<u8>>::new()));
        let asked = Arc::new(Mutex::new(vec![]));
        let (door, own, heard) = (TcpListener::bind("127.0.0.1:0").unwrap(), says.clone(), asked.clone());
        let base = format!("http://127.0.0.1:{}", door.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for link in door.incoming() {
                let (mut link, mut asked, mut piece) = (link.unwrap(), Vec::new(), [0; 4096]);
                while !asked.ends_with(b"\r\n\r\n") {
                    match link.read(&mut piece) {
                        Ok(n @ 1..) => asked.extend(&piece[..n]),
                        _ => break,
                    }
                }
                let asked = String::from_utf8_lossy(&asked).into_owned();
                let path = asked.split(' ').nth(1).unwrap_or_default().to_string();
                heard.lock().unwrap().push(asked);
                let answer = own.lock().unwrap().get(&path).cloned();
                let busy = answer.as_deref() == Some(BUSY);
                let head = if busy {
                    "503 Service Unavailable"
                } else if answer.is_some() {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let body = answer.unwrap_or_default();
                let _ = write!(link, "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = link.write_all(&body);
            }
        });
        GitHub { base, says, asked }
    }
}

impl GitHub {
    /// The same PC, but it asks here.
    pub fn asked_by(&self, pc: Pc) -> Pc {
        pc.with_env(PAGES, &self.base).with_env("no_proxy", "*")
    }

    /// What this address says from now on.
    pub fn put(&self, path: &str, bytes: impl Into<Vec<u8>>) {
        self.says.lock().unwrap().insert(path.into(), bytes.into());
    }

    /// What ProtonDB says about a game.
    pub fn rate(&self, number: u32, tier: &str, reports: u64) {
        let says = json!({"bestReportedTier": "platinum", "confidence": "good", "score": 0.6, "tier": tier, "total": reports, "trendingTier": tier});
        self.put(&format!("/api/v1/reports/summaries/{number}.json"), says.to_string());
    }

    /// The files of one release of a project, with their whole names.
    pub fn release_of(&self, project: &str, tag: &str, title: &str, files: &[(&str, Vec<u8>)]) -> Json {
        let mut assets = vec![];
        for (name, bytes) in files {
            let path = format!("/{project}/releases/download/{tag}/{name}");
            assets.push(json!({"name": name, "size": bytes.len(), "browser_download_url": format!("{}{path}", self.base)}));
            self.put(&path, bytes.clone());
        }
        json!({"tag_name": tag, "name": title, "published_at": "2026-12-20T10:00:00Z", "draft": false, "prerelease": false, "assets": assets})
    }

    /// One release of GE-Proton, each file with its checksum: (name without its ending, archive).
    pub fn release(&self, tag: &str, title: &str, files: &[(String, Vec<u8>)]) -> Json {
        let of = |(stem, archive): &(String, Vec<u8>)| {
            let list = format!("{}  {stem}.tar.gz\n", sum(archive)).into_bytes();
            [(format!("{stem}.tar.gz"), archive.clone()), (format!("{stem}.sha512sum"), list)]
        };
        let all: Vec<(String, Vec<u8>)> = files.iter().flat_map(of).collect();
        self.release_of(GE, tag, title, &all.iter().map(|(name, bytes)| (&name[..], bytes.clone())).collect::<Vec<_>>())
    }

    /// The releases of GE-Proton.
    pub fn publish(&self, releases: Vec<Json>) {
        self.put(&format!("/repos/{GE}/releases?per_page=15"), Json::Array(releases).to_string());
    }
}
