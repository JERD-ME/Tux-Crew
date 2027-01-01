// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Programs in a sandbox: with Bubblewrap, a downloaded AppImage, program or script finds the programs of the system and a home folder of its own, and
//! none of the user's files. What else it may reach, such as the network, is ticked for each one. Apps from Flathub and the Snap Store have a sandbox
//! already, see `sandboxes.rs` and `permissions.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::cleanup::shown;
use crate::files::{self, real_path};
use crate::pc::{Counts, Emit, Pc, Silence, Stopper};
use crate::step::{Ended, ended};
use crate::tasks::{self, Start};
use crate::{apart, apps, keep, menuentry, names, notices, text, tr};

pub const PROGRAM: &str = "bwrap";
/// The word behind which the app itself expects the number of a sandbox. The app menu uses it.
pub const OPTION: &str = "--sandbox";

/// Where a program in a sandbox finds its own home folder, itself, and the folders that it may see.
const HOME: &str = "/home/user";
const APP: &str = "/app";
const SHARED: &str = "/shared";

/// What an AppImage is asked to do for unpacking itself, and the folder that it makes.
const UNPACK: &str = "--appimage-extract";
const UNPACKED: &str = "squashfs-root";

/// Parts of /etc that many programs read: where libraries, fonts and certificates are, and how sound and pictures come out. Nobody's own data.
const SETTINGS: [&str; 30] = [
    "ld.so.cache",
    "ld.so.conf",
    "ld.so.conf.d",
    "alternatives",
    "localtime",
    "fonts",
    "ssl",
    "pki/tls",
    "pki/ca-trust",
    "ca-certificates",
    "ca-certificates.conf",
    "crypto-policies",
    "mime.types",
    "protocols",
    "services",
    "gtk-2.0",
    "gtk-3.0",
    "gtk-4.0",
    "alsa",
    "asound.conf",
    "pulse",
    "drirc",
    "glvnd",
    "egl",
    "vulkan",
    "OpenCL",
    "nvidia",
    "X11/xkb",
    "terminfo",
    "host.conf",
];

/// Variables that say how the desktop looks and which language it speaks.
const PASSED: [&str; 21] = [
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_MONETARY",
    "LC_MEASUREMENT",
    "LC_PAPER",
    "TZ",
    "TERM",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XCURSOR_SIZE",
    "XCURSOR_THEME",
    "GDK_SCALE",
    "GDK_DPI_SCALE",
    "QT_SCALE_FACTOR",
    "QT_AUTO_SCREEN_SCALE_FACTOR",
    "GTK_THEME",
];

/// How its windows come to the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Windows {
    Wayland,
    /// X11 as well, where programs see each other.
    X11,
    None,
}

impl Windows {
    pub const ALL: [(Windows, &'static str); 3] = [(Windows::Wayland, "wayland"), (Windows::X11, "x11"), (Windows::None, "none")];

    pub fn word(self) -> &'static str {
        Windows::ALL.iter().find(|(one, _)| *one == self).map_or("", |(_, word)| word)
    }

    pub fn of(word: &str) -> Option<Windows> {
        Windows::ALL.iter().find(|(_, one)| *one == word).map(|(one, _)| *one)
    }

    pub fn words(self) -> String {
        match self {
            Windows::Wayland => tr!("Through Wayland only, which keeps programs apart better than X11"),
            Windows::X11 => tr!("Through X11, too. Then it can see other X11 programs and what is typed there"),
            Windows::None => tr!("None, it works in text"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Boxed {
    pub id: String,
    pub name: String,
    pub file: PathBuf,
    /// What is written behind the program when it is started.
    pub words: Vec<String>,
    pub windows: Windows,
    pub online: bool,
    pub sound: bool,
    pub graphics: bool,
    /// It also sees the other files in the folder of the program.
    pub around: bool,
    /// Its home folder stays. Otherwise it forgets everything when it ends.
    pub keeps: bool,
    pub reads: Vec<PathBuf>,
    pub writes: Vec<PathBuf>,
    /// The time and the size of the AppImage that is unpacked now.
    pub unpacked: Option<(i64, u64)>,
}

// ---------- what the file is --------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Image,
    Program,
}

/// What ELF files of this PC have in their field for the processor. The second one is for older programs that it can run as well.
const MACHINES: [u16; 2] = if cfg!(target_arch = "aarch64") { [183, 40] } else { [62, 3] };

/// Can this file run in a sandbox? The error says why not.
pub fn kind(file: &Path) -> Result<Kind, String> {
    let mut start = Vec::with_capacity(64);
    fs::File::open(file).and_then(|f| f.take(64).read_to_end(&mut start)).map_err(|e| text::reason(&e))?;
    let has = |sign: &[u8]| start.starts_with(sign);
    if has(b"\x7fELF") && start.len() >= 20 {
        let machine = if start[5] == 2 { u16::from_be_bytes([start[18], start[19]]) } else { u16::from_le_bytes([start[18], start[19]]) };
        if !MACHINES.contains(&machine) {
            return Err(tr!("This program is for another kind of processor."));
        }
        return match &start[8..11] {
            b"AI\x02" => Ok(Kind::Image),
            b"AI\x01" => Err(tr!("This is an AppImage of the first kind, which can't be unpacked for a sandbox. Newer ones can.")),
            _ => Ok(Kind::Program),
        };
    }
    if has(b"#!") {
        return Ok(Kind::Program);
    }
    Err(if has(b"MZ") {
        tr!("This is a program for Windows. The page Gaming has the tools for those.")
    } else if has(b"!<arch>\n") || has(&[0xed, 0xab, 0xee, 0xdb]) {
        tr!("This is a package. It gets installed for the whole PC, so a sandbox can't hold it.")
    } else if has(b"PK") || has(&[0x1f, 0x8b]) || has(&[0xfd, b'7', b'z']) || has(&[0x28, 0xb5, 0x2f, 0xfd]) || has(b"BZh") || has(b"7z") {
        tr!("This is a packed file. Unpack it first, and then choose the program that is in it.")
    } else {
        tr!("This isn't a program.")
    })
}

// ---------- remembering them --------------------------------------------------------------

fn file(pc: &Pc) -> PathBuf {
    names::config(pc).join("sandboxes.json")
}

/// The folder of this sandbox: its home folder, and what the app has made for it.
pub fn room(pc: &Pc, id: &str) -> PathBuf {
    store(pc).join(id)
}

fn store(pc: &Pc) -> PathBuf {
    pc.data_home().join(names::ID).join("sandboxes")
}

/// What the program sees as its home folder.
pub fn home(pc: &Pc, id: &str) -> PathBuf {
    room(pc, id).join("home")
}

impl Boxed {
    fn read(row: &Value) -> Option<Boxed> {
        let word = |name: &str| Some(row.get(name)?.as_str()?.to_string());
        let yes = |name: &str| row.get(name)?.as_bool();
        let list = |name: &str| row.get(name)?.as_array()?.iter().map(|s| s.as_str().map(String::from)).collect::<Option<Vec<_>>>();
        let paths = |name: &str| Some(list(name)?.into_iter().map(PathBuf::from).collect());
        let id = word("id").filter(|id| is_id(id))?;
        let unpacked = row.get("unpacked").and_then(|one| Some((one["time"].as_i64()?, one["size"].as_u64()?)));
        Some(Boxed {
            id,
            name: word("name")?,
            file: word("file")?.into(),
            words: list("words")?,
            windows: Windows::of(&word("windows")?)?,
            online: yes("online")?,
            sound: yes("sound")?,
            graphics: yes("graphics")?,
            around: yes("around")?,
            keeps: yes("keeps")?,
            reads: paths("reads")?,
            writes: paths("writes")?,
            unpacked,
        })
    }

    fn row(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "file": self.file, "words": self.words, "windows": self.windows.word(), "online": self.online,
            "sound": self.sound, "graphics": self.graphics, "around": self.around, "keeps": self.keeps, "reads": self.reads, "writes": self.writes,
            "unpacked": self.unpacked.map(|(time, size)| json!({"time": time, "size": size})),
        })
    }

    /// Folders are kept with their real paths: a link could lead to somewhere else at the next start, and a program that may change the folder in
    /// which it lies could see to that.
    fn with_real_folders(mut self) -> Boxed {
        self.reads.iter_mut().chain(&mut self.writes).for_each(|folder| *folder = real_path(folder));
        self
    }

    /// Why this can't be a sandbox. others: those that are there.
    pub fn problem(&self, pc: &Pc, others: &[Boxed]) -> Option<String> {
        if self.name.trim().is_empty() || self.name.chars().any(char::is_control) {
            return Some(tr!("Give it a name."));
        }
        if others.iter().any(|one| one.id != self.id && one.name.trim() == self.name.trim()) {
            return Some(tr!("There is already one with this name."));
        }
        if !self.file.is_absolute() || self.file.to_str().is_none() {
            return Some(tr!("The app can't use this path: {path}", path = self.file.display().to_string()));
        }
        // the download can be gone when it is unpacked
        if (self.unpacked.is_none() || self.file.exists())
            && let Err(why) = kind(&self.file)
        {
            return Some(why);
        }
        let around = self.file.parent().filter(|_| self.around);
        self.reads.iter().chain(&self.writes).map(PathBuf::as_path).chain(around).find_map(|folder| too_much(pc, folder))
    }
}

/// Why no sandbox may see this folder.
fn too_much(pc: &Pc, folder: &Path) -> Option<String> {
    let (path, real) = (shown(pc, folder), real_path(folder));
    if !folder.is_absolute() || folder.to_str().is_none() {
        return Some(tr!("Write the whole path: {path}", path));
    }
    if real_path(&pc.home).starts_with(&real) {
        return Some(tr!("{path} holds your whole home folder, so the program would see all of your files. Choose the folders that it needs.", path));
    }
    // whoever may write there could give themselves more, and the passwords of encrypted backups can be there
    for own in [names::config(pc), store(pc)] {
        let own = real_path(&own);
        if own.starts_with(&real) || real.starts_with(&own) {
            return Some(tr!("{path} holds the settings of this app, which no sandbox may reach.", path));
        }
    }
    None
}

fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.chars().all(|c| c.is_ascii_alphanumeric())
}

pub fn load(pc: &Pc) -> Result<Vec<Boxed>, String> {
    let damaged = || tr!("the list of your sandboxes is damaged: {path}", path = shown(pc, &file(pc)));
    match fs::read(file(pc)) {
        Ok(data) => {
            let rows: Vec<Value> = serde_json::from_slice(&data).map_err(|_| damaged())?;
            rows.iter().map(Boxed::read).collect::<Option<_>>().ok_or_else(damaged)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(text::reason(&e)),
    }
}

fn save(pc: &Pc, all: &[Boxed]) -> Result<(), String> {
    let rows: Vec<Value> = all.iter().map(Boxed::row).collect();
    files::keep_private(&file(pc), format!("{:#}\n", Value::from(rows))).map_err(|e| text::reason(&e))
}

pub fn find(pc: &Pc, id: &str) -> Result<Boxed, String> {
    load(pc)?.into_iter().find(|one| one.id == id).ok_or_else(|| tr!("This sandbox isn't on the list any more."))
}

pub fn add(pc: &Pc, new: Boxed) -> Result<(), String> {
    let mut all = load(pc)?;
    all.push(new.with_real_folders());
    save(pc, &all)
}

/// What the user has changed in this old one. Another program needs to be unpacked again. If the old one isn't what it was, the change would take
/// something back that nobody has seen, such as a right that was just taken away.
pub fn change(pc: &Pc, old: &Boxed, new: &Boxed) -> Result<(), String> {
    let mut all = load(pc)?;
    let now = all.iter_mut().find(|one| one.id == new.id).ok_or_else(|| tr!("This sandbox isn't on the list any more."))?;
    if (Boxed { unpacked: old.unpacked, ..now.clone() }) != *old {
        return Err(tr!("The sandbox was changed meanwhile, so nothing was saved. Look at it, and try again."));
    }
    let unpacked = now.unpacked.filter(|_| now.file == new.file);
    *now = Boxed { unpacked, ..new.clone() }.with_real_folders();
    let (is_there, new) = (in_menu(pc, &new.id), now.clone());
    save(pc, &all)?;
    if is_there { add_to_menu(pc, &new) } else { Ok(()) }
}

/// Notes which AppImage is unpacked now.
fn note_unpacked(pc: &Pc, id: &str, unpacked: Option<(i64, u64)>) -> Result<(), String> {
    let mut all = load(pc)?;
    if let Some(one) = all.iter_mut().find(|one| one.id == id) {
        one.unpacked = unpacked;
    }
    save(pc, &all)
}

/// Is this folder, or something in it, on the never-touch list? The error says so.
fn may_go(pc: &Pc, folder: &Path) -> Result<(), String> {
    if keep::guard(pc).map_err(|why| why.to_string())?.near(folder) {
        return Err(tr!("{path} stays: {stays}.", path = shown(pc, folder), stays = keep::stays()));
    }
    Ok(())
}

/// Takes it off the list and deletes its folder, with everything that the program has saved there. The program itself stays where it was.
pub fn forget(pc: &Pc, id: &str) -> Result<(), String> {
    let mut all = load(pc)?;
    if !running(pc, id).is_empty() {
        return Err(still_running());
    }
    may_go(pc, &room(pc, id))?;
    let _ = take_from_menu(pc, id);
    files::remove_made(&room(pc, id)).map_err(|e| text::reason(&e))?;
    all.retain(|one| one.id != id);
    save(pc, &all)
}

/// Deletes what the program has saved. It starts like new the next time.
pub fn empty(pc: &Pc, id: &str) -> Result<(), String> {
    if !running(pc, id).is_empty() {
        return Err(still_running());
    }
    may_go(pc, &home(pc, id))?;
    files::remove_made(&home(pc, id)).map_err(|e| text::reason(&e))
}

fn still_running() -> String {
    tr!("The program is running. Stop it first.")
}

// ---------- does it work here? ------------------------------------------------------------

/// Why no sandbox can be made on this PC, and what helps. None: it works.
pub fn why_not(pc: &Pc) -> Option<(String, String)> {
    if !pc.have(PROGRAM) {
        return Some((tr!("Sandboxes are made by the program Bubblewrap. It isn't installed."), String::new()));
    }
    let try_it = [PROGRAM, "--unshare-all", "--ro-bind", "/", "/", "--proc", "/proc", "--dev", "/dev", "true"];
    let said = pc.clone().cut_off(can_shut(pc)).ask(20.0, &[], try_it);
    if said.code == 0 {
        return None;
    }
    let is = |setting: &str, value: &str| pc.word(format!("/proc/sys/{setting}")).trim() == value;
    if is("kernel/apparmor_restrict_unprivileged_userns", "1") {
        return Some((
            tr!("AppArmor doesn't let Bubblewrap make a sandbox here."),
            tr!(
                "Ubuntu has a rule that allows it to Bubblewrap alone. These commands turn it on:\nsudo apt install apparmor-profiles\nsudo ln -s /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/\nsudo systemctl reload apparmor"
            ),
        ));
    }
    for (setting, value) in [("user/max_user_namespaces", "0"), ("kernel/unprivileged_userns_clone", "0")] {
        if is(setting, value) {
            let name = setting.replace('/', ".");
            return Some((
                tr!("This PC is set so that only root can make a sandbox: {name} is {value}.", name, value),
                tr!("The page System info, Kernel settings, can change that. It was turned off for a reason, such as a harder system."),
            ));
        }
    }
    let why = said.errors.trim().lines().last().unwrap_or_default();
    Some((tr!("Bubblewrap can't make a sandbox on this PC: {why}", why), String::new()))
}

/// Can sockets without a file be kept from a program? They belong to the network, and Bubblewrap itself can't. Where it has more rights than the
/// user, it can't be held back: those systems allow sandboxes to root alone.
fn can_shut(pc: &Pc) -> bool {
    let has_more = pc.which(PROGRAM).and_then(|file| file.metadata().ok()).is_some_and(|about| about.uid() == 0 && about.mode() & 0o4000 != 0);
    apart::can_shut() && !has_more
}

/// Does a program that may go online also reach the screen of X11 here, or other programs of the desktop, without being allowed to?
pub fn leaks(pc: &Pc) -> bool {
    has_open_doors(pc) && !can_shut(pc)
}

/// Sockets without a file that lead to the screen of X11 or to the programs of the desktop.
fn has_open_doors(pc: &Pc) -> bool {
    let doors = ["@/tmp/.X11-unix/X", "@/tmp/dbus-"];
    pc.read("/proc/net/unix")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .any(|name| doors.iter().any(|door| name.starts_with(door)))
}

/// What a program with these rights gets besides, in words.
pub fn leak_words() -> String {
    tr!(
        "The kernel of this PC can't keep a program that goes online from the screen of X11. It can then see other X11 programs and what is typed there, also when it isn't allowed X11. Linux 6.12 and newer can."
    )
}

// ---------- the sandbox itself ------------------------------------------------------------

/// The words of a command, with what goes in front of it.
#[derive(Default)]
struct Words {
    env: Vec<OsString>,
    all: Vec<OsString>,
}

impl Words {
    fn add<S: AsRef<OsStr>>(&mut self, words: impl IntoIterator<Item = S>) {
        self.all.extend(words.into_iter().map(|w| w.as_ref().to_os_string()));
    }

    /// option: --ro-bind, --bind, or one of them with "-try", which doesn't mind when nothing is there.
    fn show(&mut self, option: &str, from: &Path, to: impl AsRef<OsStr>) {
        self.add([option.as_ref(), from.as_os_str(), to.as_ref()]);
    }

    fn set(&mut self, name: &str, value: impl AsRef<OsStr>) {
        let mut pair = OsString::from(format!("{name}="));
        pair.push(value);
        self.env.push(pair);
    }

    /// Nothing of the user's own variables comes along, such as keys for some service.
    fn command(self, program: &str, more: &[String]) -> Vec<OsString> {
        let start = ["env", "-i"].iter().map(OsString::from);
        start.chain(self.env).chain([PROGRAM.into()]).chain(self.all).chain([program.into()]).chain(more.iter().map(OsString::from)).collect()
    }
}

/// What every sandbox has: the programs of the system, which it can't change, and nothing else. stays: it lives on when the one that started it ends.
fn bare(pc: &Pc, stays: bool) -> Words {
    let mut w = Words::default();
    w.set("PATH", "/usr/local/bin:/usr/bin:/bin:/usr/games:/usr/local/games");
    w.add(["--unshare-all", "--new-session", "--hostname", "sandbox"]);
    if !stays {
        w.add(["--die-with-parent"]);
    }
    w.show("--ro-bind", Path::new("/usr"), "/usr");
    for name in ["bin", "sbin", "lib", "lib32", "lib64", "libx32"] {
        let (here, there) = (pc.path(format!("/{name}")), format!("/{name}"));
        if let Ok(to) = fs::read_link(&here) {
            w.add(["--symlink".as_ref(), to.as_os_str(), there.as_ref()]);
        } else if here.is_dir() {
            w.show("--ro-bind", Path::new(&there), &there);
        }
    }
    w.add(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    for name in SETTINGS {
        let path = format!("/etc/{name}");
        if pc.exists(&path) {
            w.show("--ro-bind-try", Path::new(&path), &path);
        }
    }
    w
}

/// Small files that take the place of the user's own: nobody has to know who is sitting here.
fn made_files(id: &str, uid: u32, gid: u32) -> [(&'static str, String); 6] {
    let number: String = id.bytes().cycle().zip(1u8..).take(16).map(|(c, n)| format!("{:02x}", c.wrapping_mul(31).wrapping_add(n))).collect();
    [
        ("passwd", format!("user:x:{uid}:{gid}:User:{HOME}:/bin/sh\nnobody:x:65534:65534:Nobody:/:/bin/false\n")),
        ("group", format!("user:x:{gid}:\nnogroup:x:65534:\n")),
        ("nsswitch.conf", "passwd: files\ngroup: files\nhosts: files dns\nservices: files\nprotocols: files\n".into()),
        ("hosts", "127.0.0.1 localhost sandbox\n::1 localhost\n".into()),
        ("hostname", "sandbox\n".into()),
        ("machine-id", format!("{number}\n")),
    ]
}

/// The cookies for the screen of X11, in a file of its own.
const COOKIES: &str = "xauthority";

/// Those for this screen from the user's file, for a PC of any name: they are kept under the name of the PC, and in the sandbox it has another one.
fn cookies(all: &[u8], host: &str, screen: &str) -> Vec<u8> {
    const LOCAL: u16 = 256;
    const ANY: u16 = 0xffff;
    let (mut rest, mut found) = (all, vec![]);
    while let Some((family, more)) = rest.split_first_chunk::<2>() {
        let mut words = [&[][..]; 4];
        rest = more;
        for word in &mut words {
            let Some((long, more)) = rest.split_first_chunk::<2>() else { return found };
            let Some((one, more)) = more.split_at_checked(u16::from_be_bytes(*long).into()) else { return found };
            (*word, rest) = (one, more);
        }
        let ([address, number, kind, cookie], family) = (words, u16::from_be_bytes(*family));
        let fits = (family == ANY || family == LOCAL && address == host.as_bytes()) && (number.is_empty() || number == screen.as_bytes());
        if fits {
            found.extend(ANY.to_be_bytes());
            for word in [&[][..], number, kind, cookie] {
                found.extend((word.len() as u16).to_be_bytes());
                found.extend(word);
            }
        }
    }
    found
}

/// Where a program finds the folders that it may see: by their names, and with a number if two have the same.
pub fn places(b: &Boxed) -> Vec<(&Path, bool, String)> {
    let mut taken = BTreeSet::new();
    let all = b.reads.iter().map(|path| (path, false)).chain(b.writes.iter().map(|path| (path, true)));
    all.map(|(path, writes)| {
        let name = path.file_name().map_or_else(|| "folder".to_string(), |n| n.to_string_lossy().into_owned());
        let names = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name} {n}")));
        let name = names.into_iter().find(|name| taken.insert(name.clone())).unwrap_or(name);
        (path.as_path(), writes, format!("{SHARED}/{name}"))
    })
    .collect()
}

impl Boxed {
    /// The whole command. Everything that it names has to be there, see `ready`.
    fn command(&self, pc: &Pc, stays: bool) -> Vec<OsString> {
        let mut w = bare(pc, stays);
        let (room, runtime) = (room(pc, &self.id), format!("/run/user/{}", pc.uid));
        for (name, _) in made_files("", 0, 0) {
            w.show("--ro-bind", &room.join("etc").join(name), format!("/etc/{name}"));
        }
        w.add(["--dir", "/var", "--symlink", "/tmp", "/var/tmp", "--symlink", "/run", "/var/run"]);
        for path in ["/var/cache/fontconfig", "/var/lib/ca-certificates"] {
            if pc.exists(path) {
                w.show("--ro-bind-try", Path::new(path), path);
            }
        }
        w.add(["--dir", &runtime]);
        for (name, value) in [("HOME", HOME), ("USER", "user"), ("LOGNAME", "user"), ("SHELL", "/bin/sh"), ("XDG_RUNTIME_DIR", &*runtime)] {
            w.set(name, value);
        }
        for name in PASSED {
            if let Some(value) = pc.env(name) {
                w.set(name, value);
            }
        }
        if self.keeps {
            w.show("--bind", &room.join("home"), HOME);
        } else {
            w.add(["--tmpfs", HOME]);
            if !places(self).is_empty() {
                w.add(["--symlink", SHARED, &format!("{HOME}/Shared")]);
            }
        }
        for (path, writes, there) in places(self) {
            w.show(if writes { "--bind" } else { "--ro-bind" }, path, there);
        }
        if self.online {
            w.add(["--share-net"]);
            w.show("--ro-bind-try", Path::new("/etc/resolv.conf"), "/etc/resolv.conf");
        }
        self.screen(pc, &mut w, &runtime);
        if self.sound {
            let pulse = own_runtime(pc).join("pulse/native");
            if pulse.exists() {
                w.show("--ro-bind", &pulse, format!("{runtime}/pulse/native"));
                w.set("PULSE_SERVER", format!("unix:{runtime}/pulse/native"));
            }
        }
        if self.graphics {
            for device in devices(pc) {
                w.show("--dev-bind-try", &device, &device);
            }
            for folder in ["/sys/bus", "/sys/class", "/sys/dev", "/sys/devices"] {
                w.show("--ro-bind-try", Path::new(folder), folder);
            }
        }
        let program = self.program(pc, &mut w);
        w.add(["--chdir", HOME]);
        w.command(&program, &self.words)
    }

    fn screen(&self, pc: &Pc, w: &mut Words, runtime: &str) {
        if self.windows == Windows::None {
            return;
        }
        if let Some(socket) = wayland(pc) {
            w.show("--ro-bind", &socket, format!("{runtime}/wayland-0"));
            w.set("WAYLAND_DISPLAY", "wayland-0");
            // programs made with Electron ask for X11 otherwise
            w.set("ELECTRON_OZONE_PLATFORM_HINT", "auto");
        }
        if self.windows != Windows::X11 {
            return;
        }
        let Some((display, socket)) = x11(pc) else { return };
        w.show("--ro-bind", &socket, socket.as_os_str());
        w.set("DISPLAY", display);
        let key = room(pc, &self.id).join("etc").join(COOKIES);
        if key.is_file() {
            w.show("--ro-bind", &key, format!("{runtime}/xauthority"));
            w.set("XAUTHORITY", format!("{runtime}/xauthority"));
        }
    }

    /// Shows the program itself, and says where it is.
    fn program(&self, pc: &Pc, w: &mut Words) -> String {
        let room = room(pc, &self.id);
        if self.unpacked.is_some() {
            w.show("--ro-bind", &room.join("program"), APP);
            w.set("APPDIR", APP);
            return format!("{APP}/AppRun");
        }
        let name = self.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let there = format!("{APP}/{name}");
        if let Some(folder) = self.file.parent().filter(|_| self.around) {
            w.show("--ro-bind", folder, APP);
        }
        let copy = room.join("copy").join(&name);
        let from = if may_run(&self.file) { &self.file } else { &copy };
        if from == &copy || !self.around {
            w.show("--ro-bind", from, &there);
        }
        there
    }

    /// What it doesn't get because it isn't there on this PC.
    fn lacking(&self, pc: &Pc) -> Option<String> {
        if let Some((path, ..)) = places(self).into_iter().find(|(path, ..)| !path.is_dir()) {
            return Some(tr!("The folder {path} isn't there, so the program doesn't start.", path = shown(pc, path)));
        }
        if let Some(path) = self.reads.iter().chain(&self.writes).find(|path| real_path(path) != **path) {
            return Some(tr!(
                "{path} leads to {real} now, and not to the folder that was chosen. So the program doesn't start. \"Change…\" can allow that one.",
                path = shown(pc, path),
                real = shown(pc, &real_path(path))
            ));
        }
        let x = || x11(pc).is_some();
        match self.windows {
            Windows::Wayland if wayland(pc).is_none() && x() => {
                Some(tr!("Your desktop runs on X11, and this sandbox has no window there. \"Change…\" can allow it X11."))
            }
            Windows::Wayland | Windows::X11 if wayland(pc).is_none() && !x() => Some(tr!("There is no desktop that could show a window.")),
            _ => None,
        }
    }
}

fn may_run(file: &Path) -> bool {
    file.metadata().is_ok_and(|m| m.mode() & 0o111 != 0)
}

fn own_runtime(pc: &Pc) -> PathBuf {
    pc.env_path("XDG_RUNTIME_DIR").unwrap_or_else(|| pc.path(format!("/run/user/{}", pc.uid)))
}

fn wayland(pc: &Pc) -> Option<PathBuf> {
    // a whole path stays what it is
    Some(own_runtime(pc).join(pc.env("WAYLAND_DISPLAY").filter(|name| !name.is_empty())?)).filter(|socket| socket.exists())
}

/// The screen of X11 and its socket. One on another computer isn't meant.
fn x11(pc: &Pc) -> Option<(String, PathBuf)> {
    let display = pc.env("DISPLAY")?;
    let number: String = display.strip_prefix(':')?.chars().take_while(char::is_ascii_digit).collect();
    let socket = PathBuf::from(format!("/tmp/.X11-unix/X{number}"));
    pc.exists(&socket).then(|| (format!(":{number}"), socket))
}

/// Is this PC's desktop one without Wayland? Then a window needs X11.
pub fn needs_x11(pc: &Pc) -> bool {
    wayland(pc).is_none()
}

/// The devices of the graphics cards.
fn devices(pc: &Pc) -> Vec<PathBuf> {
    let mut all = vec![PathBuf::from("/dev/dri"), PathBuf::from("/dev/kfd")];
    all.retain(|path| pc.exists(path));
    let names = pc.list("/dev").into_iter().filter_map(|p| p.file_name()?.to_str().map(String::from));
    all.extend(names.filter(|name| name.starts_with("nvidia")).map(|name| Path::new("/dev").join(name)));
    all.sort();
    all
}

// ---------- getting it ready --------------------------------------------------------------

fn stamp(file: &Path) -> Option<(i64, u64)> {
    file.metadata().ok().map(|m| (m.mtime(), m.len()))
}

fn new_folder(path: &Path) -> Result<(), String> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path).map_err(|e| text::reason(&e))
}

/// Makes the folders and files that the sandbox needs. An AppImage is unpacked, and again when its file has changed.
fn ready(pc: &Pc, b: &mut Boxed, emit: &mut dyn Emit, stopper: &Stopper) -> Result<(), Ended> {
    let failed = |why: String| Ended::with(ended::FAILED, why);
    let room = room(pc, &b.id);
    for name in ["home", "etc"] {
        new_folder(&room.join(name)).map_err(failed)?;
    }
    for (name, words) in made_files(&b.id, pc.uid, nix::unistd::getgid().as_raw()) {
        files::write_whole(&room.join("etc").join(name), words).map_err(|e| failed(text::reason(&e)))?;
    }
    let keys = room.join("etc").join(COOKIES);
    files::remove_made(&keys).map_err(|e| failed(text::reason(&e)))?;
    if let Some((screen, _)) = x11(pc).filter(|_| b.windows == Windows::X11) {
        let own = pc.env_path("XAUTHORITY").unwrap_or_else(|| pc.home.join(".Xauthority"));
        let found = cookies(&fs::read(own).unwrap_or_default(), &pc.word("/proc/sys/kernel/hostname"), screen.trim_start_matches(':'));
        if !found.is_empty() {
            files::keep_private(&keys, found).map_err(|e| failed(text::reason(&e)))?;
        }
    }
    if b.keeps && !places(b).is_empty() {
        // only a hint, and the program can have put something else there
        let _ = std::os::unix::fs::symlink(SHARED, room.join("home/Shared"));
    }
    let now = stamp(&b.file);
    let program = room.join("program");
    let is_folder = program.symlink_metadata().is_ok_and(|about| about.is_dir());
    let there = b.unpacked.is_some() && is_folder && program.join("AppRun").symlink_metadata().is_ok();
    if now.is_none() && there {
        return Ok(()); // the download is gone, and the program is still here
    }
    match kind(&b.file).map_err(failed)? {
        Kind::Image if there && b.unpacked == now => Ok(()),
        Kind::Image => unpack(pc, b, emit, stopper),
        Kind::Program => {
            if b.unpacked.take().is_some() {
                note_unpacked(pc, &b.id, None).map_err(failed)?;
                files::remove_made(&program).map_err(|e| failed(text::reason(&e)))?;
            }
            if may_run(&b.file) { Ok(()) } else { copy(pc, b).map_err(failed) }
        }
    }
}

/// A download isn't allowed to run yet, and it stays so: what runs is a copy that only the sandbox gets.
fn copy(pc: &Pc, b: &Boxed) -> Result<(), String> {
    let folder = room(pc, &b.id).join("copy");
    files::remove_made(&folder).map_err(|e| text::reason(&e))?;
    new_folder(&folder)?;
    let to = folder.join(b.file.file_name().unwrap_or_default());
    fs::copy(&b.file, &to).and_then(|_| fs::set_permissions(&to, fs::Permissions::from_mode(0o700))).map_err(|e| text::reason(&e))
}

/// The folder of the program that an AppImage has made. It can also be a link to another one that it made. One that leads out of there isn't followed.
fn made_in(new: &Path) -> Option<PathBuf> {
    let (top, made) = (fs::canonicalize(new).ok()?, fs::canonicalize(new.join(UNPACKED)).ok()?);
    (made.is_dir() && made != top && made.starts_with(&top) && made.join("AppRun").symlink_metadata().is_ok()).then_some(made)
}

/// An AppImage unpacks itself. That is its own code already, so it does so in a sandbox that has only one folder to write to.
fn unpack(pc: &Pc, b: &mut Boxed, emit: &mut dyn Emit, stopper: &Stopper) -> Result<(), Ended> {
    let failed = |why: String| Ended::with(ended::FAILED, why);
    let stamp = stamp(&b.file);
    let room = room(pc, &b.id);
    let (new, program) = (room.join("new"), room.join("program"));
    for folder in [&new, &room.join("copy")] {
        files::remove_made(folder).map_err(|e| failed(text::reason(&e)))?;
    }
    new_folder(&new).map_err(failed)?;
    let end = unpack_to(pc, b, &new, &program, emit, stopper);
    for folder in [&new, &room.join("copy")] {
        let _ = files::remove_made(folder);
    }
    end?;
    emit.line(&tr!("It is unpacked now and takes {size} on the disk.", size = text::human(files::folder_size(pc, &program))));
    b.unpacked = stamp;
    note_unpacked(pc, &b.id, stamp).map_err(failed)
}

fn unpack_to(pc: &Pc, b: &Boxed, new: &Path, program: &Path, emit: &mut dyn Emit, stopper: &Stopper) -> Result<(), Ended> {
    let failed = |why: String| Ended::with(ended::FAILED, why);
    let room = room(pc, &b.id);
    emit.line(&tr!("Unpacking {name}. This is done in a sandbox, too.", name = b.name));
    let runs = may_run(&b.file);
    if !runs {
        copy(pc, b).map_err(failed)?;
    }
    let mut w = bare(pc, false);
    w.show("--ro-bind", &if runs { b.file.clone() } else { room.join("copy").join(b.file.file_name().unwrap_or_default()) }, "/image");
    w.show("--bind", new, "/unpacked");
    w.add(["--chdir", "/unpacked"]);
    // some list every file, others nothing
    let mut said: Vec<String> = vec![];
    let mut hear = |line: &str| {
        if !line.starts_with(UNPACKED) {
            said.push(line.to_string());
            if said.len() > 10 {
                said.remove(0);
            }
        }
    };
    let limited = pc.clone().cut_off(can_shut(pc));
    let code = limited.stream_with(&w.command("/image", &[UNPACK.into()]), &mut Counts(&mut hear), None, stopper);
    let made = made_in(new).filter(|_| code == 0);
    let Some(made) = made else {
        if stopper.stopped() {
            return Err(ended::STOPPED.into());
        }
        said.iter().for_each(|line| emit.line(line));
        return Err(failed(tr!("It couldn't be unpacked. The AppImage may be damaged, or the drive is full.")));
    };
    // some are write-protected, and then the folder couldn't be moved
    fs::set_permissions(&made, fs::Permissions::from_mode(0o700))
        .and_then(|()| files::remove_made(program))
        .and_then(|()| fs::rename(&made, program))
        .map_err(|e| failed(text::reason(&e)))
}

// ---------- starting and stopping ---------------------------------------------------------

/// What both ways of starting need first.
fn before(pc: &Pc, id: &str, emit: &mut dyn Emit, stopper: &Stopper) -> Result<Boxed, Ended> {
    let failed = |why: String| Ended::with(ended::FAILED, why);
    let mut b = find(pc, id).map_err(failed)?;
    if !running(pc, id).is_empty() {
        return Err(failed(tr!("It is running already.")));
    }
    if let Some((why, how)) = why_not(pc) {
        how.lines().for_each(|line| emit.line(line));
        return Err(failed(why));
    }
    if let Some(why) = b.problem(pc, &[]).or_else(|| b.lacking(pc)) {
        return Err(failed(why));
    }
    ready(pc, &mut b, emit, stopper)?;
    if b.online && b.windows != Windows::X11 && leaks(pc) {
        emit.line(&leak_words());
    }
    Ok(b)
}

impl Boxed {
    /// This PC for its command. A program that may have X11 looks for the screen at the socket without a file first.
    fn limits(&self, pc: &Pc) -> Pc {
        pc.clone().cut_off(self.windows != Windows::X11 && can_shut(pc))
    }
}

/// Seconds after which a program that is still there has started.
const STARTING: f64 = 3.0;

/// Starts the program for itself: it stays when this app closes.
pub fn start(pc: &Pc, id: &str, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    let b = match before(pc, id, emit, stopper) {
        Ok(b) => b,
        Err(end) => return end,
    };
    let mut command = b.command(pc, true);
    if let Some(env) = pc.which("env") {
        command[0] = env.into();
    }
    let how = Start { command, env: pc.env_of_user(), folder: pc.home.clone(), unit: String::new(), bare: false };
    if let Err(e) = tasks::start(&b.limits(pc), &how) {
        return Ended::with(ended::FAILED, text::reason(&e));
    }
    let end = pc.steady() + STARTING;
    while pc.steady() < end {
        pc.sleep(0.25);
    }
    if running(pc, id).is_empty() {
        return Ended::with(ended::FAILED, tr!("It has ended already. \"Start and listen\" shows what it says."));
    }
    Ended::with(ended::DONE, tr!("It is running"))
}

/// Runs the program, and shows what it says. It ends with this app.
pub fn listen(pc: &Pc, id: &str, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    let b = match before(pc, id, emit, stopper) {
        Ok(b) => b,
        Err(end) => return end,
    };
    match b.limits(pc).stream_with(&b.command(pc, false), emit, None, stopper) {
        _ if stopper.stopped() => ended::STOPPED.into(),
        0 => ended::DONE.into(),
        code => Ended::with(ended::FAILED, tr!("It ended with the code {code}", code)),
    }
}

/// The processes of Bubblewrap that hold this sandbox.
pub fn running(pc: &Pc, id: &str) -> Vec<u32> {
    all_running(pc).remove(id).unwrap_or_default()
}

/// The same for every sandbox, by their numbers.
pub fn all_running(pc: &Pc) -> BTreeMap<String, Vec<u32>> {
    let store = store(pc).to_string_lossy().into_owned() + "/";
    let mut all: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for folder in pc.list("/proc") {
        let Some(pid) = folder.file_name().and_then(|n| n.to_str()?.parse().ok()) else { continue };
        if fs::read_to_string(folder.join("comm")).unwrap_or_default().trim() != PROGRAM {
            continue;
        }
        let line = fs::read(folder.join("cmdline")).unwrap_or_default();
        let id = line.split(|&b| b == 0).find_map(|word| Some(std::str::from_utf8(word).ok()?.strip_prefix(&store)?.split('/').next()?.to_string()));
        if let Some(id) = id {
            all.entry(id).or_default().push(pid);
        }
    }
    all
}

/// What these processes have started, and what those have.
fn below(pc: &Pc, tops: &[u32]) -> Vec<u32> {
    let parents: Vec<(u32, u32)> = pc
        .list("/proc")
        .iter()
        .filter_map(|folder| {
            let pid = folder.file_name()?.to_str()?.parse().ok()?;
            let stat = fs::read_to_string(folder.join("stat")).ok()?;
            // the name stands in brackets and can have anything in it
            Some((pid, stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?))
        })
        .collect();
    let mut all = tops.to_vec();
    let mut at = 0;
    while at < all.len() {
        let parent = all[at];
        all.extend(parents.iter().filter(|(pid, above)| *above == parent && !all.contains(pid)).map(|(pid, _)| *pid).collect::<Vec<_>>());
        at += 1;
    }
    all.split_off(tops.len())
}

/// Seconds that a program gets for closing.
const PATIENCE: f64 = 6.0;

/// Asks the program to close, and ends the whole sandbox if it doesn't.
pub fn stop(pc: &Pc, id: &str, emit: &mut dyn Emit) -> Ended {
    let tops = running(pc, id);
    if tops.is_empty() {
        return Ended::with(ended::DONE, tr!("It wasn't running"));
    }
    let signal = |name: &str, pids: &[u32], emit: &mut dyn Emit| {
        if !pids.is_empty() {
            let words: Vec<String> = ["kill", name].iter().map(ToString::to_string).chain(pids.iter().map(u32::to_string)).collect();
            pc.stream(&words, emit);
        }
    };
    let inside: Vec<u32> = below(pc, &tops).into_iter().filter(|pid| !tops.contains(pid)).collect();
    signal("-TERM", &inside, emit);
    let end = pc.steady() + PATIENCE;
    while pc.steady() < end && !running(pc, id).is_empty() {
        pc.sleep(0.2);
    }
    signal("-KILL", &running(pc, id), emit);
    let end = pc.steady() + PATIENCE;
    while pc.steady() < end && !running(pc, id).is_empty() {
        pc.sleep(0.2);
    }
    if running(pc, id).is_empty() { ended::DONE.into() } else { Ended::with(ended::FAILED, tr!("It is still running.")) }
}

// ---------- the app menu ------------------------------------------------------------------

fn menu_file(pc: &Pc, id: &str) -> PathBuf {
    pc.data_home().join(format!("applications/{}-sandbox-{id}.desktop", names::ID))
}

pub fn in_menu(pc: &Pc, id: &str) -> bool {
    menu_file(pc, id).exists()
}

/// None: nothing may start the app from the place where it is now.
fn menu_text(pc: &Pc, b: &Boxed) -> Option<String> {
    let exec = menuentry::exec_with(pc, &[OPTION, &b.id])?;
    let name = tr!("{name} (sandbox)", name = b.name).replace('\\', r"\\");
    Some(format!("[Desktop Entry]\nType=Application\nName={name}\n{exec}Icon=application-x-executable\nTerminal=false\nCategories=Utility;\n"))
}

/// Entries that are there and lead to a place where the app was before are written again.
pub fn renew_menu(pc: &Pc, all: &[Boxed]) {
    for b in all {
        if fs::read_to_string(menu_file(pc, &b.id)).is_ok_and(|now| menu_text(pc, b).is_some_and(|text| text != now)) {
            let _ = add_to_menu(pc, b);
        }
    }
}

/// An entry of its own in the app menu. This app starts the program from there, without its window.
pub fn add_to_menu(pc: &Pc, b: &Boxed) -> Result<(), String> {
    let Some(text) = menu_text(pc, b) else {
        return Err(tr!("The app menu can't start Tux Crew from the place where it is now."));
    };
    let file = menu_file(pc, &b.id);
    fs::create_dir_all(file.parent().unwrap_or(&file)).and_then(|()| files::write_whole(&file, text)).map_err(|e| text::reason(&e))?;
    menuentry::tell_the_desktop(pc);
    Ok(())
}

pub fn take_from_menu(pc: &Pc, id: &str) -> Result<(), String> {
    match fs::remove_file(menu_file(pc, id)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(text::reason(&e)),
        _ => {
            menuentry::tell_the_desktop(pc);
            Ok(())
        }
    }
}

/// What the entry in the app menu does. There is no window that could say why it didn't work.
pub fn from_menu(pc: &Pc, id: &str) -> i32 {
    let end = start(pc, id, &mut Silence, &Stopper::default());
    if end.code != ended::DONE {
        let name = find(pc, id).map_or_else(|_| names::NAME.to_string(), |b| b.name);
        let why = end.words.unwrap_or_else(|| tr!("It couldn't be started."));
        notices::send(pc, &name, &why, None, false);
    }
    end.code
}

/// What is written in a field, as the words behind the program.
pub fn words_of(line: &str) -> Result<Vec<String>, String> {
    apps::words_of(line).ok_or_else(|| tr!("A quotation mark is open in: {line}", line))
}

/// The other way round.
pub fn line_of(words: &[String]) -> String {
    words.iter().map(|word| crate::typed::quoted(word)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;
