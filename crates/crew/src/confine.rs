// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! SELinux and AppArmor, the walls around programs: whether they are up, what they blocked and why, and the smallest change that helps when they
//! block something that you want. Turning them off isn't one of those.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crew_base::confine::{ARMOR, CONFIG, ENFORCE, NAMESPACES, OURS, RULES, SILENT, SWITCHES, is_cut, journal};
pub use crew_base::confine::{MAY_SWITCH, may_loosen};

use crate::base64;
use crate::logs::sees_all;
use crate::pc::Pc;
use crate::report::Report;
use crate::step::{Fix, Mark};
use crate::{tr, trn};

pub const PART: &str = "BLOCKED PROGRAMS";
pub const LOOK: &str = "look-confine";
pub const ON: &str = "confine on";
pub const KEEP_ON: &str = "confine keep-on";
pub const LABEL_ALL: &str = "confine label-all";
/// In seconds.
const WEEK: f64 = 7.0 * 86400.0;
/// Files whose labels are compared, at most: each takes a moment.
const COMPARED: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    SeLinux,
    AppArmor,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::SeLinux => "SELinux",
            Kind::AppArmor => "AppArmor",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    Blocks,
    /// What it would block is only written down.
    Logs,
    #[default]
    Off,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    pub kind: Kind,
    pub mode: Mode,
    /// After the next start of the PC, if that is another one.
    pub later: Option<Mode>,
    /// Programs without rules of their own may not make namespaces.
    pub namespaces: bool,
}

/// None: this system has neither of them.
pub fn state(pc: &Pc) -> Option<State> {
    let line = pc.read("/proc/cmdline").unwrap_or_default();
    let started = |word: &str| line.split_whitespace().any(|w| w == word);
    let config = pc.read(CONFIG).and_then(|text| {
        let value = text.lines().rev().find_map(|line| line.trim().strip_prefix("SELINUX="))?.trim().to_ascii_lowercase();
        match &value[..] {
            // the line of the kernel wins over the file
            _ if started("selinux=0") => Some(Mode::Off),
            "enforcing" if started("enforcing=0") => Some(Mode::Logs),
            "enforcing" => Some(Mode::Blocks),
            "permissive" => Some(Mode::Logs),
            "disabled" => Some(Mode::Off),
            _ => None,
        }
    });
    let selinux = |mode| State { kind: Kind::SeLinux, mode, later: config.filter(|later| *later != mode), namespaces: false };
    let armor = |mode| State { kind: Kind::AppArmor, mode, later: None, namespaces: mode == Mode::Blocks && pc.word(NAMESPACES) == "1" };
    match (&pc.word(ENFORCE)[..], &pc.word(ARMOR)[..]) {
        ("1", _) => Some(selinux(Mode::Blocks)),
        ("0", _) => Some(selinux(Mode::Logs)),
        (_, "Y") => Some(armor(Mode::Blocks)),
        _ if config.is_some() => Some(selinux(Mode::Off)),
        (_, "N") => Some(armor(Mode::Off)),
        _ => None,
    }
}

/// Lets SELinux block again, until the next start.
pub fn turn_on() -> Fix {
    let note = tr!("Until the next start of the PC. If something stops working then, a restart brings the old state back.");
    Fix::admin(ON, tr!("Turn SELinux on again"), note)
}

// ---------- what was blocked ----------

/// What a program wanted, in the order of how much it says.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Want {
    Namespace,
    /// To run what it has written into its memory.
    OwnCode,
    Run,
    Change,
    Read,
    Connect,
    Listen,
    LookInto,
    Signal,
    /// One of the powers of the administrator, such as "sys_admin".
    Power(String),
    Talk,
    Mount,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    pub program: String,
    /// The rules that it ran under: a type such as "httpd_t", or a profile.
    pub rules: String,
    pub wants: Vec<Want>,
    /// On what: a path, a name or a number.
    pub on: String,
    /// The label that it has, for SELinux.
    pub label: String,
    /// It went through, and was only written down.
    pub logged: bool,
    pub count: usize,
    pub last: f64,
    /// The file of the program, if the log has it.
    pub file: String,
    /// The switch that is there for just this, if it was something special.
    switch: &'static str,
}

/// The fields behind "avc:  denied  { read } for ", or those of AppArmor. A name with special characters is written as the numbers of its bytes.
fn fields(text: &str) -> HashMap<&str, String> {
    let (mut found, mut rest) = (HashMap::new(), text);
    while let Some((before, after)) = rest.split_once('=') {
        let key = before.rsplit([' ', '\'', ',']).next().unwrap_or_default();
        // "msg='apparmor=…": what a program says is packed into one field
        if let Some(inside) = after.strip_prefix('\'') {
            rest = inside;
            continue;
        }
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => after.split_once(' ').unwrap_or((after, "")),
        };
        let coded = !after.starts_with('"') && ["name", "path", "comm", "exe", "profile", "execpath"].contains(&key);
        let value = if coded { uncoded(value).unwrap_or_else(|| value.to_string()) } else { value.to_string() };
        if !key.is_empty() {
            found.entry(key).or_insert(value);
        }
        rest = next;
    }
    found
}

fn uncoded(text: &str) -> Option<String> {
    if text.len() < 2 || !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok()).collect();
    Some(String::from_utf8_lossy(&bytes?).chars().map(|c| if c.is_control() { ' ' } else { c }).collect())
}

/// "system_u:system_r:httpd_t:s0" is "httpd_t".
fn kind_of(context: &str) -> &str {
    context.split(':').nth(2).unwrap_or(context)
}

/// Numbers of processes would make each time another thing.
fn general(path: &str) -> String {
    let part = |part: &str| if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) { "…".to_string() } else { part.to_string() };
    if path.starts_with("/proc/") { path.split('/').map(part).collect::<Vec<_>>().join("/") } else { path.to_string() }
}

fn of_selinux(text: &str) -> Option<Block> {
    let after = text.split_once("denied")?.1;
    let (inside, rest) = after.split_once('{')?.1.split_once('}')?;
    let f = fields(rest);
    let get = |key: &str| f.get(key).cloned().unwrap_or_default();
    let class = get("tclass");
    let class = class.trim_end_matches('\'');
    let mut wants: Vec<Want> = inside.split_whitespace().map(|word| want(word, class)).collect();
    wants.sort();
    wants.dedup();
    // a port, or a name on D-Bus. Those such as ":1.30" are another one each time
    let port = [get("dest"), get("interface"), get("src")].into_iter().find(|p| !p.is_empty() && !p.starts_with(':'));
    let on = [get("path"), get("name")].into_iter().find(|n| !n.is_empty()).map(|n| general(&n)).or(port);
    let label = get("tcontext");
    let rules = get("scontext");
    let rules = kind_of(&rules);
    // D-Bus and systemd look up the rules for others, and then "exe" is the one that looked
    let for_others = text.contains("USER_AVC");
    let file = if for_others { String::new() } else { get("exe") };
    let program = match (get("comm"), for_others) {
        (name, _) if !name.is_empty() => name,
        (_, true) => rules.strip_suffix("_t").unwrap_or(rules).into(),
        _ => file.rsplit('/').next().unwrap_or_default().into(),
    };
    Some(Block {
        program,
        rules: rules.into(),
        wants,
        on: on.unwrap_or_default(),
        label: kind_of(&label).into(),
        logged: get("permissive") == "1",
        count: 1,
        file,
        switch: inside.split_whitespace().map(|word| switch_of(word, class)).find(|name| !name.is_empty()).unwrap_or_default(),
        ..Block::default()
    })
}

fn switch_of(word: &str, class: &str) -> &'static str {
    match word {
        "execheap" => "selinuxuser_execheap",
        "execstack" => "selinuxuser_execstack",
        "execmod" => "selinuxuser_execmod",
        "mmap_zero" => "mmap_low_allowed",
        "ptrace" if class == "process" => "deny_ptrace",
        "map" if class == "file" => "domain_can_mmap_files",
        _ => "",
    }
}

fn want(word: &str, class: &str) -> Want {
    let other = || Want::Other(format!("{word} ({class})"));
    match (class, word) {
        (_, "execheap" | "execstack" | "execmem" | "execmod" | "mmap_zero") => Want::OwnCode,
        ("user_namespace" | "cap_userns" | "cap2_userns", _) => Want::Namespace,
        ("capability" | "capability2", _) => Want::Power(word.into()),
        ("process", "ptrace") => Want::LookInto,
        ("process", "signal" | "sigkill" | "sigstop" | "signull" | "sigchld") => Want::Signal,
        ("dbus" | "unix_stream_socket" | "unix_dgram_socket", _) => Want::Talk,
        ("filesystem", "mount" | "remount" | "unmount") => Want::Mount,
        (c, "name_bind" | "listen" | "accept" | "node_bind") if c.ends_with("socket") => Want::Listen,
        (c, _) if c.ends_with("_socket") => Want::Connect,
        ("file" | "dir" | "lnk_file" | "chr_file" | "blk_file" | "sock_file" | "fifo_file", _) => match word {
            "execute" | "execute_no_trans" | "entrypoint" => Want::Run,
            "read" | "open" | "getattr" | "map" | "ioctl" | "search" | "lock" | "watch" | "watch_reads" | "watch_mount" => Want::Read,
            _ => Want::Change,
        },
        _ => other(),
    }
}

fn of_armor(text: &str) -> Option<Block> {
    let f = fields(text);
    let get = |key: &str| f.get(key).cloned().unwrap_or_default();
    // dbus-daemon writes other names than the kernel
    let rules = [get("profile"), get("label")].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
    let operation = get("operation");
    let talks = operation.starts_with("dbus");
    let last = |name: String, sign: &[char]| name.rsplit(sign).next().unwrap_or_default().to_string();
    // "snap.firefox.firefox" and "/usr/bin/man"
    let program = [get("comm"), last(get("label"), &['.', '/']), last(get("exe"), &['/'])].into_iter().find(|name| !name.is_empty());
    let mask = [get("denied_mask"), get("requested_mask")].into_iter().find(|m| !m.is_empty()).unwrap_or_default();
    let wants = match &operation[..] {
        "userns_create" => vec![Want::Namespace],
        // what comes after that, under the rules that nearly nothing is allowed by
        _ if rules == "unprivileged_userns" => vec![Want::Namespace],
        "capable" => vec![Want::Power(get("capname"))],
        "ptrace" => vec![Want::LookInto],
        "signal" => vec![Want::Signal],
        "mount" | "umount" | "pivotroot" => vec![Want::Mount],
        "exec" => vec![Want::Run],
        "listen" | "bind" | "accept" => vec![Want::Listen],
        _ if talks => vec![Want::Talk],
        _ if get("family") == "unix" => vec![Want::Talk],
        _ if f.contains_key("family") => vec![Want::Connect],
        o => {
            let letter = |c: char| match c {
                'r' | 'm' | 'k' => Some(Want::Read),
                'w' | 'a' | 'c' | 'd' | 'l' => Some(Want::Change),
                'x' => Some(Want::Run),
                _ => None,
            };
            let mut all: Vec<Want> = mask.rsplit(':').next().unwrap_or_default().chars().filter_map(letter).collect();
            all.sort();
            all.dedup();
            if all.is_empty() { vec![Want::Other(o.into())] } else { all }
        }
    };
    let on = if wants[0] == Want::Namespace {
        String::new()
    } else {
        // names on D-Bus such as ":1.30" are another one each time
        let says = |name: &String| !name.is_empty() && !(talks && name.starts_with(':'));
        ["name", "peer", "interface", "path"].iter().map(|key| get(key)).find(says).map(|n| general(&n)).unwrap_or_default()
    };
    Some(Block {
        program: program.unwrap_or_default(),
        rules,
        wants,
        on,
        logged: get("apparmor") == "ALLOWED",
        count: 1,
        file: get("execpath"),
        ..Block::default()
    })
}

/// When it was: at the beginning of the line, or in what the kernel says: "audit(1703854689.843:234)".
fn moment(line: &str) -> f64 {
    let first = line.split_whitespace().next().and_then(|word| word.parse().ok()).filter(|at| *at > 1e8);
    first.or_else(|| line.split_once("audit(")?.1.split(':').next()?.parse().ok()).unwrap_or(0.0)
}

/// All that the log says was blocked, each thing once, the last one first.
pub fn read(lines: &[impl AsRef<str>]) -> Vec<Block> {
    read_since(lines, 0.0)
}

/// The same, but nothing that is older. Files with logs go back for months.
fn read_since(lines: &[impl AsRef<str>], since: f64) -> Vec<Block> {
    // what the kernel says also comes from the part of the journal that is for this, and then it stands there twice
    let twice = lines.iter().any(|line| line.as_ref().contains("]: AVC "));
    let (mut all, mut files): (Vec<Block>, HashMap<String, String>) = (vec![], HashMap::new());
    let mut seen = HashSet::new();
    // The same event can be in several logs: in files with its number, "audit(1703854689.843:234)", and in the journal only with its time
    let (mut numbered, mut timed) = (HashSet::new(), HashMap::<_, Vec<f64>>::new());
    for line in lines.iter().map(AsRef::as_ref) {
        if twice && line.contains("audit: type=1400") || !seen.insert(line) {
            continue;
        }
        let found = if line.contains("avc:") { of_selinux(line) } else { of_armor(line) };
        let Some(mut block) = found.filter(|b| !b.program.is_empty()) else { continue };
        if !block.file.is_empty() {
            files.insert(block.program.clone(), block.file.clone());
        }
        if line.contains("apparmor=\"AUDIT\"") {
            continue; // it went through so far
        }
        block.last = moment(line);
        if block.last > 0.0 && block.last < since {
            continue;
        }
        let key = (block.program.clone(), block.rules.clone(), block.on.clone(), block.wants.clone());
        match line.split_once("audit(").and_then(|(_, rest)| Some(rest.split_once(')')?.0)) {
            Some(number) => {
                let known = timed.get(&key).is_some_and(|all| all.iter().any(|at| (at - block.last).abs() < 0.05));
                if known || !numbered.insert((number, key)) {
                    continue;
                }
            }
            None => timed.entry(key).or_default().push(block.last),
        }
        let same = |b: &&mut Block| (&b.program, &b.rules, &b.on, b.logged) == (&block.program, &block.rules, &block.on, block.logged);
        match all.iter_mut().find(same) {
            Some(old) => {
                old.count += 1;
                old.last = old.last.max(block.last);
                old.wants.extend(block.wants);
                old.wants.sort();
                old.wants.dedup();
            }
            None => all.push(block),
        }
    }
    for block in &mut all {
        if let Some(file) = files.get(&block.program).filter(|_| block.file.is_empty()) {
            block.file.clone_from(file);
        }
    }
    all.sort_by(|a, b| b.last.total_cmp(&a.last));
    all
}

/// As much as this account may see. None: the log didn't answer.
pub fn blocks(pc: &Pc) -> Option<Blocked> {
    let said = pc.ask(60.0, &[], journal());
    // it can end with 1 when nothing fits
    let answered = said.code == 0 || said.code == 1 && said.out.trim().is_empty() && said.errors.trim().is_empty();
    let lines: Vec<&str> = said.out.lines().collect();
    answered.then(|| Blocked { all: read(&lines), cut: is_cut(lines.len()) })
}

/// What was blocked in the last week.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Blocked {
    pub all: Vec<Block>,
    /// There was more than is read, so the oldest are missing.
    pub cut: bool,
}

/// With the sentence about that, if it is so.
pub fn older_are_missing() -> String {
    tr!("The log has more than is read here, so older ones are missing.")
}

/// On some systems auditd keeps what SELinux blocks to itself, in a file that only root can read, and the journal knows nothing of it.
pub fn kept_apart(pc: &Pc) -> bool {
    let heard = || pc.run_for(20.0, ["journalctl", "-q", "-n", "1", "-o", "cat", "--no-pager", "_TRANSPORT=audit"]);
    pc.exists("/var/log/audit") && matches!(heard(), (0 | 1, said) if said.is_empty())
}

impl Block {
    /// "Files (httpd) wanted to change /srv/web/index.html."
    pub fn sentence(&self) -> String {
        let (program, what) = (&self.program, &self.on);
        let what = if what.is_empty() { tr!("something of the kind {label}", label = self.label) } else { what.clone() };
        match &self.wants[..] {
            [] => String::new(),
            [Want::Namespace, ..] => tr!(
                "{program} wanted to make a namespace: a room of its own, in which browsers and other apps lock up what they don't trust.",
                program
            ),
            [Want::OwnCode, ..] => tr!(
                "{program} wanted to run code that it had just written into its memory. Attackers do that too, but so do some games, emulators and Wine.",
                program
            ),
            [Want::Run, ..] => tr!("{program} wanted to run {what}.", program, what),
            [Want::Change, ..] => tr!("{program} wanted to change {what}.", program, what),
            [Want::Read, ..] => tr!("{program} wanted to read {what}.", program, what),
            [Want::Connect, ..] if self.on.is_empty() => tr!("{program} wanted to use the network.", program),
            [Want::Connect, ..] => tr!("{program} wanted to use the network: {what}.", program, what),
            [Want::Listen, ..] => tr!("{program} wanted to wait for connections from others: {what}.", program, what),
            [Want::LookInto, ..] => tr!("{program} wanted to look into another program: {what}.", program, what),
            [Want::Signal, ..] => tr!("{program} wanted to send a signal to another program: {what}.", program, what),
            [Want::Power(power), ..] => tr!("{program} wanted to use a power of the administrator: {power}.", program, power),
            [Want::Talk, ..] => tr!("{program} wanted to talk to another program: {what}.", program, what),
            [Want::Mount, ..] => tr!("{program} wanted to mount or unmount something: {what}.", program, what),
            [Want::Other(what), ..] => tr!("{program} wanted to do this: {what}.", program, what),
        }
    }

    /// In a word or two, for the list.
    pub fn short(&self) -> String {
        let word = |want: &Want| match want {
            Want::Namespace => tr!("make a namespace"),
            Want::OwnCode => tr!("run code from its memory"),
            Want::Run => tr!("run"),
            Want::Change => tr!("change"),
            Want::Read => tr!("read"),
            Want::Connect => tr!("use the network"),
            Want::Listen => tr!("wait for connections"),
            Want::LookInto => tr!("look into a program"),
            Want::Signal => tr!("send a signal"),
            Want::Power(power) => power.clone(),
            Want::Talk => tr!("talk to a program"),
            Want::Mount => tr!("mount"),
            Want::Other(what) => what.clone(),
        };
        self.wants.iter().map(word).collect::<Vec<_>>().join(", ")
    }

    /// A program that usually can't go on without what was blocked.
    fn matters(&self) -> bool {
        !self.logged && matches!(self.wants[..], [Want::Namespace | Want::OwnCode, ..])
    }
}

// ---------- what helps ----------

/// The smallest change after which it isn't blocked any more.
#[derive(Debug, Clone, PartialEq)]
pub enum Cure {
    /// The file has a wrong label: it is, and should be.
    Label { path: String, is: String, should: String },
    /// One of the switches that the rules have for this.
    Switch(&'static str, bool),
    /// An exception for this program. "": the log doesn't say where it is.
    Program(String),
}

/// What a switch allows, and what that costs.
pub fn about_switch(name: &str) -> (String, String) {
    let memory = || {
        tr!(
            "Every program that you start may do that then. A program with a security hole is easier to take over that way, so leave it off unless something that you need doesn't run without it."
        )
    };
    let homes = || tr!("A home folder there can be read by services that otherwise couldn't look into a home folder.");
    match name {
        "selinuxuser_execheap" => (tr!("Programs may run code from their working memory"), memory()),
        "selinuxuser_execmod" => (tr!("Programs may change their own code while they run"), memory()),
        "selinuxuser_execstack" => (tr!("Programs may run code from their stack"), memory()),
        "mmap_low_allowed" => (
            tr!("Programs may use the lowest part of the memory (very old Windows programs in Wine need it)"),
            tr!("This part is locked because some attacks on the kernel begin there."),
        ),
        "domain_can_mmap_files" => {
            (tr!("Services may load any file into their memory that they may read"), tr!("What they may read doesn't change by that."))
        }
        "deny_ptrace" => (
            tr!("Programs may look into others again, as debuggers and some game launchers do"),
            tr!("A program that was taken over can then read passwords out of others that you have open."),
        ),
        "use_nfs_home_dirs" => (tr!("Home folders may be on a network share (NFS)"), homes()),
        "use_samba_home_dirs" => (tr!("Home folders may be on a Windows share (SMB)"), homes()),
        "use_fusefs_home_dirs" => (tr!("Home folders may be on a FUSE file system"), homes()),
        "samba_enable_home_dirs" => (
            tr!("This PC may share home folders with others (Samba)"),
            tr!("Whoever can sign in to the share gets to the files in the home folder of that account."),
        ),
        "httpd_enable_homedirs" => {
            (tr!("The web server may read home folders"), tr!("If somebody breaks into the web server, they can read your files too."))
        }
        "httpd_can_network_connect" => (
            tr!("The web server may connect to other computers"),
            tr!("If somebody breaks into the web server, they can go on from there to others in your network."),
        ),
        "virt_use_nfs" => {
            (tr!("Virtual machines and containers may use files on a network share (NFS)"), tr!("What breaks out of one of them can get at them."))
        }
        "virt_use_samba" => {
            (tr!("Virtual machines and containers may use files on a Windows share (SMB)"), tr!("What breaks out of one of them can get at them."))
        }
        "virt_use_usb" => (tr!("Virtual machines may use USB devices"), tr!("What breaks out of a virtual machine can get at them.")),
        "container_use_devices" => {
            (tr!("Containers may use the devices of this PC, such as the graphics card"), tr!("They can get at all devices then, not only at one."))
        }
        "container_manage_cgroup" => {
            (tr!("Containers may manage groups of processes, as those with systemd in them do"), tr!("Such a container has more to say on this PC."))
        }
        _ => (name.to_string(), String::new()),
    }
}

/// The switch that the rules have for something like this.
fn switch_for(block: &Block) -> Option<&'static str> {
    let (rules, label) = (&block.rules[..], &block.label[..]);
    let free = rules.starts_with("unconfined") || rules.starts_with("user_") || rules.starts_with("staff_") || rules.starts_with("sysadm_");
    let home = label.starts_with("user_home") || label == "home_root_t";
    let guest = rules.starts_with("svirt") || rules == "container_t";
    // the switches for home folders are for those who have one, and for those who let them in
    let of_people = free || ["sshd_t", "xdm_t", "local_login_t"].contains(&rules);
    let name = match () {
        () if !block.switch.is_empty() => Some(block.switch).filter(|name| free || ["deny_ptrace", "domain_can_mmap_files"].contains(name))?,
        () if rules == "smbd_t" && home => "samba_enable_home_dirs",
        () if rules == "httpd_t" && home => "httpd_enable_homedirs",
        () if rules == "httpd_t" && block.wants.contains(&Want::Connect) => "httpd_can_network_connect",
        () if guest && label == "nfs_t" => "virt_use_nfs",
        () if guest && label == "cifs_t" => "virt_use_samba",
        () if rules.starts_with("svirt") && label == "usb_device_t" => "virt_use_usb",
        () if rules == "container_t" && label == "cgroup_t" => "container_manage_cgroup",
        () if rules == "container_t" && label.ends_with("device_t") => "container_use_devices",
        () if of_people && label == "nfs_t" => "use_nfs_home_dirs",
        () if of_people && label == "cifs_t" => "use_samba_home_dirs",
        () if of_people && label == "fusefs_t" => "use_fusefs_home_dirs",
        () => return None,
    };
    Some(name)
}

/// Is the switch there, and not yet where it would help?
fn can_switch(pc: &Pc, name: &str) -> Option<(&'static str, bool)> {
    let (name, to) = *MAY_SWITCH.iter().find(|s| s.0 == name)?;
    let now = pc.word(format!("{SWITCHES}/{name}"));
    let now = now.split_whitespace().next()?;
    (now != if to { "1" } else { "0" }).then_some((name, to))
}

/// What `restorecon` would do about the label of a file: what it is, and what it should be.
pub fn wrong_label(pc: &Pc, path: &str) -> Option<(String, String)> {
    let (_, out) = pc.run_for(20.0, ["restorecon", "-n", "-v", path]);
    // "Would relabel /srv/x from unconfined_u:object_r:user_home_t:s0 to unconfined_u:object_r:httpd_sys_content_t:s0"
    let line = out.lines().find(|line| line.contains(path))?;
    let (rest, should) = line.rsplit_once(" to ")?;
    let is = rest.rsplit_once(" from ")?.1;
    Some((kind_of(is).to_string(), kind_of(should.trim()).to_string())).filter(|(is, should)| is != should)
}

/// What helps with each of them.
pub fn cures(pc: &Pc, state: &State, blocks: &[Block]) -> Vec<Option<Cure>> {
    let mut compared: BTreeMap<&str, Option<(String, String)>> = BTreeMap::new();
    let cure = |block| match state.kind {
        Kind::AppArmor => {
            (state.namespaces && block_is_namespace(block) && !has_helped(pc, block)).then(|| Cure::Program(whole_program(pc, &block.file)))
        }
        Kind::SeLinux => {
            let path = &block.on[..];
            if path.starts_with('/') && !path.starts_with("/proc/") && !path.starts_with("/sys/") {
                if compared.len() < COMPARED && !compared.contains_key(path) {
                    compared.insert(path, if pc.exists(path) { wrong_label(pc, path) } else { None });
                }
                if let Some(Some((is, should))) = compared.get(path) {
                    return Some(Cure::Label { path: path.into(), is: is.clone(), should: should.clone() });
                }
            }
            switch_for(block).and_then(|name| can_switch(pc, name)).map(|(name, to)| Cure::Switch(name, to))
        }
    };
    blocks.iter().map(cure).collect()
}

fn block_is_namespace(block: &Block) -> bool {
    block.wants.first() == Some(&Want::Namespace)
}

/// Was an exception made for this program since then? The log keeps what was before that for a week.
fn has_helped(pc: &Pc, block: &Block) -> bool {
    if !block_is_namespace(block) {
        return false;
    }
    let plain = |name: &str| name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    pc.list(RULES).iter().filter(|file| file.file_name().is_some_and(|name| name.to_string_lossy().starts_with(OURS))).any(|file| {
        let made = file.metadata().and_then(|about| about.modified()).ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let Some(program) = program_in(&text) else { return false };
        // what is inside of an AppImage has another path, and mostly the same name
        let name = plain(program.rsplit('/').next().unwrap_or_default());
        let fits = block.file == program || whole_program(pc, &block.file).is_empty() && name.starts_with(&plain(&block.program));
        fits && made.is_some_and(|made| made.as_secs_f64() >= block.last)
    })
}

/// The program in a file with rules that this app has made.
fn program_in(text: &str) -> Option<&str> {
    text.lines().find(|line| line.starts_with("profile "))?.split('"').nth(1)
}

/// "" for what is inside of an AppImage: it lies in another place each time, and the exception has to be for the file itself.
fn whole_program(pc: &Pc, file: &str) -> String {
    let lasts = !file.is_empty() && !file.contains("/.mount_") && !file.starts_with("/tmp/") && pc.exists(file);
    let runs = Path::new(file).file_name().is_some_and(|n| !crew_base::confine::runs_anything(&n.to_string_lossy()));
    if lasts && runs { file.to_string() } else { String::new() }
}

// ---------- what only root can see ----------

/// The rules of a program, for AppArmor.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profile {
    pub name: String,
    pub logs: bool,
    /// Not the ones that are only there to let a program do something.
    pub blocks: bool,
    /// Its file. "": another program looks after it, such as Snap.
    pub file: String,
    /// It was made in this app, for one program.
    pub ours: bool,
    /// It was told to only log. Without that, whoever made the rules wants it that way.
    pub loose: bool,
}

/// What the admin helper answers to `LOOK`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rest {
    pub profiles: Vec<Profile>,
    /// Kinds of programs whose rules only log, by somebody's wish.
    pub loose: Vec<String>,
    /// Switches that somebody has changed, and where they are now.
    pub switches: Vec<(String, bool)>,
    /// SELinux didn't say what somebody has changed, so the two lists above can lack something.
    pub unread: bool,
}

/// None: the log didn't answer.
pub fn from_admin(lines: &[String], now: f64) -> (Option<Blocked>, Rest) {
    let mut parts: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut part = "";
    for line in lines {
        match line.strip_prefix("@@ ") {
            Some(name) => part = name,
            None => parts.entry(part).or_default().push(line),
        }
    }
    let get = |name: &str| parts.get(name).cloned().unwrap_or_default();
    let profile = |line: &str| {
        let cells: Vec<&str> = line.splitn(4, '\t').collect();
        let [mode, file, how, name] = cells[..] else { return None };
        let blocks = ["enforce", "kill"].contains(&mode);
        Some(Profile { name: name.into(), logs: mode == "complain", blocks, file: file.into(), ours: how == "ours", loose: how == "loose" })
    };
    let switch = |line: &str| {
        let (name, rest) = line.split_once('(')?;
        Some((name.trim().to_string(), rest.trim_start().starts_with("on")))
    };
    let rest = Rest {
        profiles: get("profiles").into_iter().filter_map(profile).collect(),
        loose: get("loose").iter().map(|line| line.trim()).filter(|t| t.ends_with("_t") && !t.contains(' ')).map(String::from).collect(),
        switches: get("switches").into_iter().filter_map(switch).collect(),
        unread: lines.iter().any(|line| line == "@@ unread"),
    };
    let log = get("log");
    let silent = log.contains(&SILENT);
    let blocks = Blocked { all: read_since(&log, now - WEEK), cut: lines.iter().any(|line| line == "@@ cut") };
    ((!silent || !blocks.all.is_empty()).then_some(blocks), rest)
}

/// Can everything be seen without a password?
pub fn sees_blocks(pc: &Pc) -> bool {
    pc.have("journalctl") && sees_all(pc)
}

// ---------- what the admin helper is told ----------

pub fn label(path: &str) -> String {
    format!("confine label {}", base64::encode(path.as_bytes()))
}
pub fn allow(switch: &str, on: bool) -> String {
    format!("confine allow {switch} {}", if on { "on" } else { "off" })
}
pub fn loosen(rules: &str, on: bool) -> String {
    format!("confine loose {} {}", base64::encode(rules.as_bytes()), if on { "on" } else { "off" })
}
pub fn except(program: &str, on: bool) -> String {
    format!("confine program {} {}", base64::encode(program.as_bytes()), if on { "on" } else { "off" })
}

/// The program that an exception of this app is for, out of its file. Everybody can read it.
pub fn program_of(pc: &Pc, profile: &Profile) -> Option<String> {
    if !profile.ours || !profile.file.starts_with(OURS) {
        return None;
    }
    let text = pc.read(format!("{}/{}", RULES, profile.file))?;
    program_in(&text).map(String::from)
}

// ---------- for other pages ----------

/// Whether something was blocked that can explain why a program doesn't work. None: this system has nothing that blocks.
pub fn blocked(pc: &Pc) -> Option<Report> {
    let state = state(pc).filter(|s| s.mode == Mode::Blocks)?;
    let title = tr!("Blocked programs");
    if !sees_blocks(pc) {
        let words = tr!("{name} is on. What it blocked can only be read with your password", name = state.kind.name());
        return Some(Report::unknown(title, words).go(PART));
    }
    let Some(Blocked { all, cut }) = blocks(pc) else {
        return Some(Report::unknown(title, tr!("Not checked: the system log didn't answer")).go(PART));
    };
    let all: Vec<Block> = all.into_iter().filter(|b| !b.logged && !has_helped(pc, b)).collect();
    if all.is_empty() && kept_apart(pc) {
        let words = tr!("{name} is on. What it blocked can only be read with your password", name = state.kind.name());
        return Some(Report::unknown(title, words).go(PART));
    }
    let hard: Vec<&Block> = all.iter().filter(|b| b.matters()).collect();
    let names = |of: &mut dyn Iterator<Item = &Block>| {
        let mut names: Vec<&str> = vec![];
        of.for_each(|b| {
            if !names.contains(&b.program.as_str()) {
                names.push(&b.program)
            }
        });
        names.into_iter().take(6).collect::<Vec<_>>().join(", ")
    };
    let details = all.iter().take(20).map(Block::sentence).chain(cut.then(older_are_missing)).collect::<Vec<_>>().join("\n");
    let report = match () {
        () if !hard.is_empty() => {
            let words = tr!(
                "{name} blocked something that these programs usually need: {names}",
                name = state.kind.name(),
                names = names(&mut hard.iter().copied())
            );
            Report::new(title, Mark::Warn, words)
        }
        () if !all.is_empty() => {
            let words = trn!(
                "{name} blocked {n} thing in the last week: {names}",
                "{name} blocked {n} things in the last week: {names}",
                all.len(),
                name = state.kind.name(),
                names = names(&mut all.iter())
            );
            Report::new(title, Mark::Info, words)
        }
        () => Report::new(title, Mark::Ok, tr!("{name} blocked nothing in the last week", name = state.kind.name())),
    };
    Some(report.details(details).go(PART))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn pc() -> (TempDir, Pc) {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        (top, pc)
    }
    fn lines(text: &str) -> Vec<&str> {
        text.lines().collect()
    }

    const HEAP: &str = "1703854689.843100 audit[7713]: AVC avc:  denied  { execheap } for  pid=7713 comm=\"wine-preloader\" \
        scontext=unconfined_u:unconfined_r:unconfined_t:s0-s0:c0.c1023 tcontext=unconfined_u:unconfined_r:unconfined_t:s0-s0:c0.c1023 tclass=process permissive=0";
    const WEB: &str = "1703854700.1 audit[90]: AVC avc:  denied  { read } for  pid=90 comm=\"httpd\" path=\"/srv/web/a b.html\" dev=\"dm-0\" ino=5 \
        scontext=system_u:system_r:httpd_t:s0 tcontext=unconfined_u:object_r:user_home_t:s0 tclass=file permissive=0";

    #[test]
    fn whether_the_walls_are_up() {
        let (_top, pc) = pc();
        assert_eq!(state(&pc), None);
        pc.put(ARMOR, "N\n");
        assert_eq!(state(&pc).map(|s| (s.kind, s.mode)), Some((Kind::AppArmor, Mode::Off)));
        pc.put(ARMOR, "Y\n");
        pc.put(NAMESPACES, "1\n");
        assert_eq!(state(&pc), Some(State { kind: Kind::AppArmor, mode: Mode::Blocks, later: None, namespaces: true }));
        pc.put(ENFORCE, "1");
        pc.put(CONFIG, "# SELINUX=disabled\nSELINUX=enforcing\nSELINUXTYPE=targeted\n");
        assert_eq!(state(&pc), Some(State { kind: Kind::SeLinux, mode: Mode::Blocks, later: None, namespaces: false }));
        pc.put(ENFORCE, "0");
        assert_eq!(state(&pc).map(|s| (s.mode, s.later)), Some((Mode::Logs, Some(Mode::Blocks))));
        std::fs::remove_file(pc.path(ENFORCE)).unwrap();
        pc.put(ARMOR, "N\n");
        assert_eq!(state(&pc).map(|s| (s.kind, s.mode, s.later)), Some((Kind::SeLinux, Mode::Off, Some(Mode::Blocks))));
    }

    #[test]
    fn no_answer_is_not_nothing_blocked() {
        let (_top, pc) = pc();
        pc.put(ARMOR, "Y\n");
        let with = |code: i32, out: &str| {
            let out = out.to_string();
            pc.clone().answers(move |_| Some((code, out.clone())))
        };
        assert_eq!(blocks(&with(0, "")), Some(Blocked::default()));
        assert_eq!(blocks(&with(1, "")), Some(Blocked::default())); // nothing fits
        assert_eq!(blocks(&with(124, HEAP)), None); // broken off
        assert_eq!(blocks(&with(0, HEAP)).map(|found| (found.all.len(), found.cut)), Some((1, false)));
        assert!(blocks(&with(0, &"x\n".repeat(4000))).unwrap().cut);
        pc.put("/var/log/journal/abc/system.journal", "");
        let known = |code: i32| blocked(&with(code, "")).map(|report| !report.unknown);
        assert_eq!((known(0), known(124)), (Some(true), Some(false)));
    }

    #[test]
    fn what_selinux_writes() {
        let found = read(&[HEAP, WEB]);
        assert_eq!(found.iter().map(|b| b.program.as_str()).collect::<Vec<_>>(), ["httpd", "wine-preloader"]); // the last one first
        let web = &found[0];
        assert_eq!((&web.rules[..], &web.label[..], &web.on[..], web.logged), ("httpd_t", "user_home_t", "/srv/web/a b.html", false));
        assert_eq!((web.wants.clone(), web.last), (vec![Want::Read], 1703854700.1));
        assert_eq!(web.sentence(), "httpd wanted to read /srv/web/a b.html.");
        assert_eq!((found[1].wants.clone(), found[1].switch), (vec![Want::OwnCode], "selinuxuser_execheap"));

        // the same once more, and for writing
        let again = WEB.replace("{ read }", "{ append }").replace("700.1", "800.1");
        let found = read(&[WEB, &again, WEB]);
        assert_eq!((found.len(), found[0].count, found[0].last), (1, 2, 1703854800.1));
        assert_eq!((found[0].short(), found[0].sentence()), ("change, read".into(), "httpd wanted to change /srv/web/a b.html.".into()));

        let port = "audit: type=1400 audit(1703854689.843:234): avc:  denied  { name_connect } for  pid=1 comm=\"httpd\" dest=5432 \
                    scontext=system_u:system_r:httpd_t:s0 tcontext=system_u:object_r:postgresql_port_t:s0 tclass=tcp_socket permissive=1";
        let found = read(&[port]);
        assert_eq!((found[0].wants.clone(), &found[0].on[..], found[0].logged, found[0].last), (vec![Want::Connect], "5432", true, 1703854689.843));
        assert_eq!(read(&[port, WEB]).len(), 1); // it stands there twice then
    }

    #[test]
    fn what_apparmor_writes() {
        let text = "1700000000.5 kernel: audit: type=1400 audit(1700000000.123:45): apparmor=\"DENIED\" operation=\"open\" class=\"file\" profile=\"snap.notes.notes\" name=\"/proc/812/stat\" pid=9 comm=\"notes\" requested_mask=\"r\" denied_mask=\"r\" fsuid=1000 ouid=0
1700000001.5 kernel: audit: type=1400 audit(1700000001.123:46): apparmor=\"DENIED\" operation=\"open\" class=\"file\" profile=\"snap.notes.notes\" name=\"/proc/99/stat\" pid=9 comm=\"notes\" requested_mask=\"r\" denied_mask=\"r\" fsuid=1000 ouid=0
1700000002.5 kernel: audit: type=1400 audit(1700000002.123:47): apparmor=\"ALLOWED\" operation=\"mknod\" class=\"file\" profile=\"/usr/bin/man\" name=2F746D702F612062 pid=9 comm=6120E282AC requested_mask=\"c\" denied_mask=\"c\" fsuid=0 ouid=0
1700000003.5 kernel: audit: type=1400 audit(1700000003.123:48): apparmor=\"DENIED\" operation=\"capable\" class=\"cap\" profile=\"cupsd\" pid=9 comm=\"cupsd\" capability=12 capname=\"net_admin\"
nothing";
        let found = read(&lines(text));
        let short: Vec<_> = found.iter().map(|b| (b.program.clone(), b.short(), b.on.clone(), b.count, b.logged)).collect();
        assert_eq!(
            short,
            [
                ("cupsd".into(), "net_admin".into(), String::new(), 1, false),
                ("a €".into(), "change".into(), "/tmp/a b".into(), 1, true),
                ("notes".into(), "read".into(), "/proc/…/stat".into(), 2, false),
            ]
        );
        assert_eq!(found[0].sentence(), "cupsd wanted to use a power of the administrator: net_admin.");
    }

    #[test]
    fn namespaces_on_ubuntu() {
        let (_top, pc) = pc();
        pc.put(ARMOR, "Y");
        pc.put(NAMESPACES, "1");
        pc.put("/opt/notes/notes", "");
        let text = "1700000000.5 kernel: audit: type=1400 audit(1700000000.1:45): apparmor=\"AUDIT\" operation=\"userns_create\" class=\"namespace\" info=\"Userns create - transitioning profile\" profile=\"unconfined\" pid=9 comm=\"notes\" requested=\"userns_create\" target=\"unprivileged_userns\" execpath=\"/opt/notes/notes\"
1700000000.6 kernel: audit: type=1400 audit(1700000000.2:46): apparmor=\"DENIED\" operation=\"capable\" class=\"cap\" profile=\"unprivileged_userns\" pid=9 comm=\"notes\" capability=21 capname=\"sys_admin\"
1700000000.7 kernel: audit: type=1400 audit(1700000000.3:47): apparmor=\"DENIED\" operation=\"userns_create\" class=\"namespace\" info=\"Userns create restricted - failed to find unprivileged_userns profile\" error=-13 profile=\"unconfined\" pid=8 comm=\"podman\" requested=\"userns_create\" denied=\"userns_create\" target=\"unprivileged_userns\"";
        let found = read(&lines(text));
        assert_eq!(found.iter().map(|b| (&b.program[..], &b.file[..])).collect::<Vec<_>>(), [("podman", ""), ("notes", "/opt/notes/notes")]);
        assert!(found.iter().all(|b| b.wants == [Want::Namespace]));
        let state = state(&pc).unwrap();
        assert_eq!(cures(&pc, &state, &found), [Some(Cure::Program(String::new())), Some(Cure::Program("/opt/notes/notes".into()))]);
        assert_eq!(cures(&pc, &State { namespaces: false, ..state }, &found), [None, None]);
        // an exception that was made later, and one for an app that has another name inside
        let all = read(&lines(&text.replace("podman", "chat")));
        pc.put("/etc/apparmor.d/tux-crew.notes.1", "profile tux-crew.notes.1 \"/opt/notes/notes\" flags=(unconfined) {\n");
        assert_eq!(cures(&pc, &state, &all), [Some(Cure::Program(String::new())), None]);
        pc.put("/etc/apparmor.d/tux-crew.chat.1", "profile tux-crew.chat.1 \"/home/alex/Chat-1.2.AppImage\" flags=(unconfined) {\n");
        assert_eq!(cures(&pc, &state, &all), [None, None]);
        for file in ["/tmp/.mount_Notesx/notes", "/opt/gone", "/usr/bin/bwrap", ""] {
            assert_eq!(whole_program(&pc, file), "", "{file}");
        }
    }

    #[test]
    fn the_smallest_change_that_helps() {
        let (_top, pc) = pc();
        let pc = pc.programs(&[(
            "restorecon -n -v /srv/web/a b.html",
            0,
            "Would relabel /srv/web/a b.html from unconfined_u:object_r:user_home_t:s0 to unconfined_u:object_r:httpd_sys_content_t:s0\n",
        )]);
        pc.put(ENFORCE, "1");
        pc.put("/srv/web/a b.html", "");
        pc.put(&format!("{SWITCHES}/selinuxuser_execheap"), "0 0");
        pc.put(&format!("{SWITCHES}/httpd_enable_homedirs"), "0 0");
        let state = state(&pc).unwrap();
        let of = |line: &str| cures(&pc, &state, &read(&[line])).remove(0);
        let label = Cure::Label { path: "/srv/web/a b.html".into(), is: "user_home_t".into(), should: "httpd_sys_content_t".into() };
        assert_eq!(of(WEB), Some(label));
        assert_eq!(of(HEAP), Some(Cure::Switch("selinuxuser_execheap", true)));
        assert_eq!(of(&WEB.replace("/srv/web/a b.html", "/home/alex/public_html/x")), Some(Cure::Switch("httpd_enable_homedirs", true)));
        // rules that have no such switch, one that is on already, and a program that the switch isn't for
        assert_eq!(of(&HEAP.replace("execheap", "execstack")), None);
        assert_eq!(of(&HEAP.replace(":unconfined_t:", ":cupsd_t:")), None);
        pc.put(&format!("{SWITCHES}/selinuxuser_execheap"), "1 1");
        assert_eq!(of(HEAP), None);
        pc.put(&format!("{SWITCHES}/deny_ptrace"), "1 1");
        assert_eq!(of(&HEAP.replace("execheap", "ptrace")), Some(Cure::Switch("deny_ptrace", false)));
    }

    #[test]
    fn each_switch_is_explained() {
        for (name, _) in MAY_SWITCH {
            let (what, cost) = about_switch(name);
            assert!(what != name && !cost.is_empty(), "{name}");
        }
    }

    #[test]
    fn what_the_helper_says() {
        let text = "@@ log\nkernel: audit: type=1400 audit(1700000003.123:48): apparmor=\"DENIED\" operation=\"signal\" profile=\"cupsd\" pid=9 comm=\"cupsd\" peer=\"unconfined\"\n\
                    @@ profiles\nenforce\tusr.bin.man\tloose\tman\ncomplain\tusr.sbin.x\t\t/usr/sbin/{x,y}\nunconfined\ttux-crew.a.1\tours\ttux-crew.a.1\nenforce\t\t\tsnap.a.b\n\
                    @@ loose\nCustomized Permissive Types\n\ncupsd_t\n@@ switches\nselinuxuser_execheap           (on   ,   on)  Allow selinuxuser to execheap\nx (off  ,  off)  y\n";
        let all: Vec<String> = text.lines().map(String::from).collect();
        let (blocks, rest) = from_admin(&all, 1700100000.0);
        let blocks = blocks.unwrap().all;
        assert_eq!(rest.profiles.iter().map(|p| p.blocks).collect::<Vec<_>>(), [true, false, false, true]);
        assert_eq!((blocks.len(), blocks[0].sentence()), (1, "cupsd wanted to send a signal to another program: unconfined.".into()));
        assert_eq!(
            rest.profiles.iter().map(|p| (&p.name[..], p.logs, p.loose, p.ours)).collect::<Vec<_>>(),
            [
                ("man", false, true, false),
                ("/usr/sbin/{x,y}", true, false, false),
                ("tux-crew.a.1", false, false, true),
                ("snap.a.b", false, false, false)
            ]
        );
        assert_eq!((rest.loose, rest.switches), (vec!["cupsd_t".to_string()], vec![("selinuxuser_execheap".into(), true), ("x".into(), false)]));
        let (_top, pc) = pc();
        pc.put("/etc/apparmor.d/tux-crew.a.1", "# x\nprofile tux-crew.a.1 \"/opt/a b\" flags=(unconfined) {\n");
        assert_eq!(program_of(&pc, &rest.profiles[2]).as_deref(), Some("/opt/a b"));
        assert_eq!(program_of(&pc, &rest.profiles[0]), None);
    }

    /// On Fedora with auditd, the journal and audit.log have the same events. The file goes back for months.
    #[test]
    fn one_event_in_two_logs_and_an_old_one() {
        let journal = WEB.replace("1703854700.1", "1703854700.123000");
        let file = |at: &str, number: u32| {
            let rest = WEB.split_once("AVC avc:").unwrap().1;
            format!("type=AVC msg=audit({at}:{number}): avc:{rest}")
        };
        let lines = |all: &[&str]| all.iter().map(|line| line.to_string()).collect::<Vec<_>>();
        let (same, later, old) = (file("1703854700.123", 7), file("1703854900.5", 8), file("1690000000.5", 1));
        let count = |all: &[&str]| {
            let (blocks, _) = from_admin(&lines(all), 1703855000.0);
            blocks.map(|found| found.all.iter().map(|b| b.count).sum::<usize>())
        };
        assert_eq!(count(&["@@ log", &journal, &same]), Some(1));
        assert_eq!(count(&["@@ log", &journal, &same, &later, &later.replace("type=AVC msg=", "Dec 29 host kernel: audit: type=1400 ")]), Some(2));
        assert_eq!(count(&["@@ log", &old]), Some(0));
        // the log didn't answer, and that isn't the same as nothing
        assert_eq!((count(&["@@ log", SILENT]), count(&["@@ log", SILENT, &later])), (None, Some(1)));
    }

    #[test]
    fn what_selinux_blocks_on_dbus() {
        let line = "1703854700.1 audit[713]: USER_AVC pid=713 uid=81 auid=4294967295 ses=4294967295 subj=system_u:system_r:system_dbusd_t:s0 \
            msg='avc:  denied  { send_msg } for msgtype=method_return dest=:1.100 spid=705 tpid=2938 scontext=system_u:system_r:firewalld_t:s0 \
            tcontext=system_u:system_r:openvpn_t:s0 tclass=dbus permissive=0 exe=\"/usr/bin/dbus-daemon\" sauid=81 hostname=? addr=? terminal=?'";
        let again = line.replace(":1.100", ":1.207").replace("1703854700.1", "1703854900.1");
        let other = line.replace("dest=:1.100", "interface=org.example.Vpn member=Up dest=org.example.Vpn").replace("firewalld_t", "unconfined_t");
        let found = read(&[line.to_string(), again, other]);
        let [one, two] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&one.program[..], &one.rules[..], &one.on[..], &one.file[..], one.count), ("firewalld", "firewalld_t", "", "", 2));
        assert_eq!((&two.program[..], &two.on[..]), ("unconfined", "org.example.Vpn"));
    }

    #[test]
    fn network_shares_have_other_switches_for_containers() {
        let switch = |rules: &str, label: &str| switch_for(&Block { rules: rules.into(), label: label.into(), ..Block::default() });
        for (rules, nfs, smb) in [
            ("container_t", Some("virt_use_nfs"), Some("virt_use_samba")),
            ("svirt_t", Some("virt_use_nfs"), Some("virt_use_samba")),
            ("unconfined_t", Some("use_nfs_home_dirs"), Some("use_samba_home_dirs")),
            ("sshd_t", Some("use_nfs_home_dirs"), Some("use_samba_home_dirs")),
            ("httpd_t", None, None),
            ("smbd_t", None, None),
        ] {
            assert_eq!((switch(rules, "nfs_t"), switch(rules, "cifs_t")), (nfs, smb), "{rules}");
        }
        assert_eq!((switch("container_t", "fusefs_t"), switch("user_t", "fusefs_t")), (None, Some("use_fusefs_home_dirs")));
    }

    #[test]
    fn what_apparmor_blocks_on_dbus() {
        let line = "1703854700.1 audit[1132]: USER_AVC pid=1132 uid=103 auid=4294967295 ses=4294967295 subj=unconfined msg='apparmor=\"DENIED\" \
            operation=\"dbus_method_call\"  bus=\"system\" path=\"/org/freedesktop/timedate1\" interface=\"org.freedesktop.DBus.Properties\" member=\"GetAll\" \
            mask=\"send\" name=\":1.30\" pid=5238 label=\"snap.notes.editor\" peer_pid=7077 peer_label=\"unconfined\" exe=\"/usr/bin/dbus-daemon\" sauid=103 hostname=? addr=? terminal=?'";
        let found = read(&[line, &line.replace("DENIED", "ALLOWED").replace(":1.30", "org.example.Mail")]);
        let [denied, allowed] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&denied.program[..], &denied.rules[..], denied.logged, allowed.logged), ("editor", "snap.notes.editor", false, true));
        assert_eq!(denied.sentence(), "editor wanted to talk to another program: org.freedesktop.DBus.Properties.");
        assert_eq!(allowed.on, "org.example.Mail");
    }

    #[test]
    fn for_the_guide() {
        let (_top, pc) = pc();
        assert!(blocked(&pc).is_none());
        let say = |text: &'static str| {
            let pc = pc.clone().answers(move |cmd| (cmd[0] == "journalctl").then(|| (i32::from(text.is_empty()), text.to_string())));
            blocked(&pc).unwrap()
        };
        pc.put(ENFORCE, "1");
        assert!(say("").summary.contains("only be read with your password"));
        pc.put("/var/log/journal/abc/system.journal", "");
        assert_eq!((say("").status, say("").summary), (Mark::Ok, "SELinux blocked nothing in the last week".into()));
        assert_eq!((say(WEB).status, say(WEB).summary), (Mark::Info, "SELinux blocked 1 thing in the last week: httpd".into()));
        assert_eq!((say(HEAP).status, say(HEAP).go.unwrap().part), (Mark::Warn, PART));
    }
}
