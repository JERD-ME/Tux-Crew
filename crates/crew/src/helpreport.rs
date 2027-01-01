// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The help report: what others need to know about this PC to help, in one text for a forum or an issue on GitHub. It stays on this PC until you
//! share it yourself, and what says who you are is taken out.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::files;
use crate::fstab;
use crate::hwinfo::{self, HIDDEN, Screen, Scrubber};
use crate::logs::{self, Source};
use crate::pc::Pc;
use crate::report::Report;
use crate::step::Mark;
use crate::system::System;
use crate::text::date;
use crate::{changes, checks, confine, crashes, drivers, names, odd, tr, trn};

/// Lines of the log, at most.
const MOST: usize = 40;
/// Letters of one line.
const LONGEST: usize = 240;
/// Where drives get a place under the name that they have.
const DRIVES: [&str; 4] = ["/run/media/", "/media/", "/mnt/", "/srv/"];
/// How far back changes are looked for, in days.
const DAYS: f64 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    System,
    Findings,
    Crashes,
    Errors,
    Changes,
}
impl Part {
    pub const ALL: [Part; 5] = [Part::System, Part::Findings, Part::Crashes, Part::Errors, Part::Changes];
    pub fn title(self) -> String {
        match self {
            Part::System => tr!("The PC and its system"),
            Part::Findings => tr!("What a quick check finds"),
            Part::Crashes => tr!("Programs that crashed"),
            Part::Errors => tr!("Errors in the log since the last start"),
            Part::Changes => tr!("What changed in the last days"),
        }
    }
}

/// Puts the whole report together. problem: in the user's own words. say: hears which part is being read.
pub fn write(pc: &Pc, system: &System, screens: &[Screen], problem: &str, parts: &[Part], say: &mut dyn FnMut(&str)) -> String {
    let mut out = vec![format!("{} {}, {}", names::NAME, names::version(), date(pc.now(), "%Y-%m-%d %H:%M"))];
    if !problem.trim().is_empty() {
        out.extend([String::new(), format!("==== {} ====", tr!("The problem")), problem.trim().to_string()]);
    }
    let hide = Private::new(pc);
    for part in Part::ALL.into_iter().filter(|part| parts.contains(part)) {
        say(&part.title());
        let text = match part {
            Part::System => about(pc, system, screens, &hide),
            Part::Findings => findings(pc, system, &hide),
            Part::Crashes => crashed(pc, &hide),
            Part::Errors => errors(pc, &hide),
            Part::Changes => changed(pc, system, &hide),
        };
        out.extend([String::new(), format!("==== {} ====", part.title()), text]);
    }
    out.join("\n") + "\n"
}

fn about(pc: &Pc, system: &System, screens: &[Screen], hide: &Private) -> String {
    let pages = hwinfo::collect(pc, system, screens, None, &mut |_| {});
    let rows = pages.iter().take(1).flat_map(|page| &page.sections).flat_map(|s| &s.rows).filter(|r| !r.private);
    let mut rows: Vec<String> = rows.map(|r| hide.hide(&format!("{}: {}", r.name, r.value))).collect();
    let odd = odd::all(pc);
    if !odd.is_empty() {
        rows.extend([String::new(), tr!("Answers that Tux Crew didn't understand:")]);
        rows.extend(odd.iter().map(|one| hide.hide(one)));
    }
    rows.join("\n")
}

fn findings(pc: &Pc, system: &System, hide: &Private) -> String {
    let mut found: Vec<Report> = vec![checks::check_disk(pc, system)];
    found.extend(checks::check_services(pc));
    found.extend(drivers::check(pc, system));
    found.extend(confine::blocked(pc));
    let line = |r: &Report| hide.hide(&format!("{} {}: {}", if r.status == Mark::Warn { "[!]" } else { "[ ]" }, r.title, r.summary));
    found.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn crashed(pc: &Pc, hide: &Private) -> String {
    let (found, about) = crashes::find(pc);
    if found.is_empty() {
        return about;
    }
    found.iter().take(10).map(|r| hide.hide(&format!("{}: {}", r.title, r.summary))).collect::<Vec<_>>().join("\n")
}

fn errors(pc: &Pc, hide: &Private) -> String {
    let Some(all) = logs::read(pc, 0, 3, Source::All) else { return tr!("The log couldn't be read, so it isn't known whether there are any.") };
    let all = logs::folded(&all);
    if all.is_empty() {
        let none = tr!("There are none.");
        return if logs::sees_all(pc) { none } else { none + " " + &tr!("Only messages of your own programs are visible to your account.") };
    }
    let one = |e: &logs::Entry| {
        let text = hide.hide(&format!("{} {}: {}", date(e.at as f64, "%m-%d %H:%M"), e.name, e.text.lines().next().unwrap_or_default()));
        let times = if e.count > 1 { format!(" (x{})", e.count) } else { String::new() };
        // not before: half a password doesn't look like one any more
        text.chars().take(LONGEST).collect::<String>() + &times
    };
    let mut lines: Vec<String> = all.iter().take(MOST).map(one).collect();
    if all.len() > MOST {
        lines.push(trn!("and {n} more", "and {n} more", all.len() - MOST));
    }
    lines.join("\n")
}

fn changed(pc: &Pc, system: &System, hide: &Private) -> String {
    let now = changes::take(pc, system);
    let before = changes::earlier(pc).take_while(|shot| pc.now() - shot.time as f64 <= DAYS * 86400.0).last();
    let Some(before) = before else { return tr!("Not known: there was no check-up in the last days to compare with.") };
    let found = changes::compare(&before, &now);
    let since = tr!("Since {time}:", time = date(before.time as f64, "%Y-%m-%d %H:%M"));
    let mut all: Vec<String> = found.look.iter().chain(&found.routine).map(|line| hide.hide(line)).collect();
    all.extend(changes::not_read(&before, &now));
    if all.is_empty() { format!("{since} {}", tr!("nothing")) } else { [vec![since], all].concat().join("\n") }
}

// ---------- taking out who you are ----------

static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\b(?:(?:25[0-5]|2[0-4][0-9]|1?[0-9]?[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1?[0-9]?[0-9])\b"));
static MAIL: LazyLock<Regex> = LazyLock::new(|| pattern(r"[\w.+-]+@(?:[\w-]+(?:\.[\w-]+)+|localhost\b)"));
/// The rest of a folder's name whose begin is hidden already.
static LONGER: LazyLock<Regex> = LazyLock::new(|| pattern(r"(/\(hidden\))[^/\n:]*[^\s/:]/"));
/// What is behind the name of a site.
static PLACE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(\b\w+://[^/\s"'?\#]+[/?\#])[^\s"')]+"#));
/// A name and a password in front of it.
static SIGN_IN: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(\b\w+://)[^/\s"']+@"#));
/// The name can have an apostrophe in it, so everything up to the last one goes.
static NETWORK: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"(?i)(\b(?:ssid|essid|connection|network)\b(?:['"]? value)?[=:]? ?)(?:'.+'|".+"|“.+”)"#));
/// As the NetworkManager writes it: vpn[number,id,"name"].
static VPN: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(\bvpn(?:-connection)?\[[^"\]\n]*)".+""#));
static JOINED: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(\bassociat(?:ed|ing|e) (?:to|with) ).+"));
/// A shared folder of another computer, as Windows writes it. Its name can have spaces.
static SHARE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"((?:^|[\s"'(=])(?://|\\\\))[^\s/\\"']+[/\\].*?(["')]|: |$)"#));
/// The same with NFS, such as nas:/photos.
static EXPORT: LazyLock<Regex> = LazyLock::new(|| pattern(r#"\b[\w.-]+(:/)[^/\s"')][^\s"')]*"#));
/// sudo, pkexec and cron write whole commands, and those can hold a password.
static COMMAND: LazyLock<Regex> = LazyLock::new(|| pattern(r"(\b(?:PWD|CWD|COMMAND|CMD|ENV|cwd|cmd)=|\bCMD \().*"));
/// Units that are named after a place, or after a drive.
static MOUNT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(\b(?:run-media|media|mnt|srv|home)-).+?(\.(?:mount|automount|swap)\b)"));
static DEVICE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(\bby-(?:label|partlabel|id|uuid|partuuid|path)-).+?(\.(?:device|swap|service|mount)\b|: |$)"));
/// What stands behind the "@" is often named after settings: a VPN after the company, a network after its people.
static INSTANCE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"([\w.:-]+@)([^@'"\n]+?)(\.(?:service|socket|timer|path|target|slice|scope)\b)"#));
/// Parts of systemd that are never named after people.
const OF_SYSTEMD: [&str; 3] = ["modprobe@", "systemd-backlight@", "systemd-pcrlock@"];
/// The home folder of anybody.
static HOME: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(/home/)[^/\s"'():,]+"#));
/// "Anna's phone". Not at the start of ordinary sentences.
static OWNER: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b(\p{Lu}[\p{L}-]+)(['’]s\b)"));
const NOBODY: &str = " It That What There Here Let He She Who Where How Today When Everything Something Nothing One ";
/// Where the user's own files are. Names begin behind it. Programs put them into /tmp, a file that a Flatpak app may open is in doc, and what
/// a file manager shows of a server is in the two behind it.
const MINE: &str = r"/home/\(hidden\)/|/root/|(?:^|[^\w/])~/|/(?:mnt|srv|(?:run/)?media)/(?:\(hidden\)/)?|\.local/share/Trash/(?:(?:files|info)/)?|/(?:var/)?tmp/|/run/user/[0-9]+/(?:doc|gvfs|kio-fuse[^/]*)/";
/// What is mounted in these belongs to the system.
const SYSTEM: [&str; 24] = [
    "/", "/afs", "/bin", "/boot", "/dev", "/efi", "/etc", "/gnu", "/lib", "/lib64", "/nix", "/opt", "/ostree", "/proc", "/run", "/sbin", "/snap",
    "/sys", "/sysroot", "/tmp", "/usr", "/var", "/home", "/root",
];

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a good pattern")
}

/// Takes out names, addresses, serial numbers, commands, and what is behind the name of a site or in the user's own folders. In doubt too much goes:
/// a report that says a little less still helps.
struct Private {
    scrubber: Scrubber,
    /// Drives, by the names that the user gave them.
    drives: Vec<String>,
    /// Finds where the user's own files are.
    mine: Regex,
    /// Network cards and disks, by the names that the kernel gives them.
    devices: Vec<String>,
}

impl Private {
    fn new(pc: &Pc) -> Private {
        let named = |place: &str| DRIVES.iter().any(|top| place.strip_prefix(top).is_some_and(|name| !name.is_empty()));
        let mounted = files::mount_table(pc).into_iter().map(|m| pc.shown(&m.place).to_string_lossy().into_owned());
        // one that isn't there now is what the report is often about
        let others = fstab::of(pc).into_iter().map(|line| line.place).filter(|place| place.starts_with('/') && place.len() > 1);
        // /srv and /mnt are links into /var on some systems, and then a text can have either
        let mut places: Vec<String> =
            mounted.chain(others).map(|place| place.strip_prefix("/var").filter(|rest| named(rest)).map_or(place.clone(), String::from)).collect();
        places.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        places.dedup();
        // a second drive can be anywhere, such as at /data
        let top = |place: &str| place.split('/').nth(1).map(|name| format!("/{name}")).unwrap_or_default();
        let others = places.iter().filter(|place| !named(place) && !SYSTEM.contains(&&top(place)[..]) && !SYSTEM.contains(&&place[..]));
        let others = others.map(|place| format!("|(?:^|[^\\w/.~]){}/", regex::escape(place))).collect::<String>();
        // a home folder can be somewhere else, too. Its own name is hidden by then
        let home = pc.shown(&pc.home).parent().map(|folder| folder.to_string_lossy().trim_end_matches('/').to_string());
        let home = home.filter(|folder| folder != "/home").map(|folder| format!(r"|{}/\(hidden\)/", regex::escape(&folder))).unwrap_or_default();
        let mine = pattern(&format!("(?m)(?:{MINE}{others}{home})"));
        // a tunnel is a network card too, and has the name of its settings
        let real = |path: &std::path::PathBuf| path.starts_with(pc.path("/sys/class/block")) || path.join("device").exists();
        let devices = ["/sys/class/net", "/sys/class/block"].into_iter().flat_map(|folder| pc.list(folder)).filter(real);
        let devices = devices.filter_map(|path| Some(path.file_name()?.to_str()?.to_string())).collect();
        Private { scrubber: Scrubber::for_all(pc), drives: places.into_iter().filter(|place| named(place)).collect(), mine, devices }
    }

    fn hide(&self, text: &str) -> String {
        let hidden = |from: &str| format!("{from}{HIDDEN}");
        let first = |pattern: &Regex, text: &str| pattern.replace_all(text, |c: &Captures| hidden(&c[1])).into_owned();
        // as systemd writes "-" and " " in the names of units
        let mut text = first(&COMMAND, &text.replace(r"\x2d", "-").replace(r"\x20", " "));
        for place in &self.drives {
            let top = DRIVES.iter().find(|top| place.starts_with(**top)).unwrap_or(&"/");
            text = text.replace(place, &hidden(top));
        }
        if !self.drives.is_empty() {
            // the name of another one can begin in the same way: "Kids" and "Kids1"
            text = LONGER.replace_all(&text, "${1}/").into_owned();
        }
        text = SIGN_IN.replace_all(&text, |c: &Captures| format!("{}{HIDDEN}@", &c[1])).into_owned();
        text = SHARE.replace_all(&text, |c: &Captures| format!("{}{HIDDEN}{}", &c[1], &c[2])).into_owned();
        // "error:/usr/lib/x" is a file of the system
        let of_system = |c: &Captures| {
            let path = &c[0][c[0].find(":/").map_or(0, |at| at + 1)..];
            ["/usr/", "/etc/", "/lib", "/bin/", "/sbin/", "/proc/", "/sys/", "/dev/", "/run/"].iter().any(|top| path.starts_with(top))
        };
        text =
            EXPORT.replace_all(&text, |c: &Captures| if of_system(c) { c[0].to_string() } else { format!("{HIDDEN}{}{HIDDEN}", &c[1]) }).into_owned();
        for pattern in [&JOINED, &NETWORK, &VPN] {
            text = first(pattern, &text);
        }
        text = self.scrubber.scrub(&text);
        text = first(&PLACE, &text);
        text = ADDRESS
            .replace_all(&text, |c: &Captures| if c[0].starts_with("127.") || &c[0] == "0.0.0.0" { c[0].to_string() } else { HIDDEN.into() })
            .into_owned();
        // "user@1000.service" is no address
        const UNITS: [&str; 9] = [".service", ".socket", ".slice", ".scope", ".timer", ".target", ".mount", ".path", ".device"];
        text = MAIL
            .replace_all(&text, |c: &Captures| if UNITS.iter().any(|end| c[0].ends_with(end)) { c[0].to_string() } else { HIDDEN.into() })
            .into_owned();
        text = INSTANCE
            .replace_all(&text, |c: &Captures| {
                let plain = c[2].chars().all(|c| c.is_ascii_digit() || ":-".contains(c)) || c[2].starts_with("tty") || OF_SYSTEMD.contains(&&c[1]);
                let of_kernel = || self.devices.iter().any(|name| c[2] == **name || c[2].strip_prefix("dev-") == Some(name));
                let is_out = c[2] == format!("luks-{HIDDEN}"); // its number was taken out above
                if plain || is_out || of_kernel() || DEVICE.is_match(&c[0]) { c[0].to_string() } else { format!("{}{HIDDEN}{}", &c[1], &c[3]) }
            })
            .into_owned();
        for pattern in [&MOUNT, &DEVICE] {
            text = pattern.replace_all(&text, |c: &Captures| format!("{}{HIDDEN}{}", &c[1], &c[2])).into_owned();
        }
        text = OWNER
            .replace_all(&text, |c: &Captures| if NOBODY.contains(&format!(" {} ", &c[1])) { c[0].into() } else { format!("{HIDDEN}{}", &c[2]) })
            .into_owned();
        files_out(&first(&HOME, &text), &self.mine)
    }
}

/// Without the names of files. They can have spaces, so all goes up to the end of what they stand in: the closing mark, a colon, or the line.
fn files_out(text: &str, mine: &Regex) -> String {
    let (mut out, mut done) = (String::new(), 0);
    while let Some(found) = mine.find_at(text, done) {
        let begin = found.start() + found.as_str().find(['/', '~', '.']).unwrap_or(0);
        out.push_str(&text[done..found.end()]);
        done = found.end();
        let rest = text[done..].split('\n').next().unwrap_or_default();
        // hidden folders belong to programs, and their names help
        if rest.is_empty() || rest.starts_with(HIDDEN) || rest.starts_with('.') || rest.starts_with(char::is_whitespace) {
            continue;
        }
        let closing = match text[..begin].chars().next_back() {
            Some(mark @ ('\'' | '"' | '`')) => Some(mark),
            Some('“' | '„') => Some('”'),
            Some('‘') => Some('’'),
            Some('(') => Some(')'),
            Some('[') => Some(']'),
            _ => None,
        };
        let end = closing.and_then(|mark| rest.rfind(mark)).or_else(|| rest.find(": ")).unwrap_or(rest.trim_end_matches(':').len());
        out.push_str(HIDDEN);
        done += end;
    }
    out + &text[done..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn pc() -> (TempDir, Pc) {
        let top = tempfile::tempdir().unwrap();
        let mut pc = Pc::pretend(top.path());
        pc.home = "/home/samuel".into();
        pc.uid = 1000;
        pc.put("/etc/hostname", "blue-whale\n");
        pc.put("/proc/sys/kernel/hostname", "blue-whale\n");
        (top, pc)
    }

    #[test]
    fn a_home_folder_somewhere_else() {
        let (_top, mut pc) = pc();
        for (home, text, left) in [
            ("/users/samuel", "no /users/samuel/Divorce/Letter.odt", "no /users/(hidden)/(hidden)"),
            ("/data/all/samuel/", "no '/data/all/samuel/Divorce/Letter.odt', /data/x", "no '/data/all/(hidden)/(hidden)', /data/x"),
            ("/samuel", "no /samuel/Divorce/Letter.odt: no", "no /(hidden)/(hidden): no"),
        ] {
            pc.home = home.into();
            assert_eq!(Private::new(&pc).hide(text), left, "{home}");
        }
    }

    #[test]
    fn who_you_are_is_taken_out() {
        let (_top, pc) = pc();
        for file in ["net/enp5s0/device/x", "net/kanzlei/mtu", "block/sda1/size"] {
            pc.put(&format!("/sys/class/{file}"), "");
        }
        let people = "ben:x:1001:1001:Benjamin User:/home/ben:/bin/sh\nmail:x:8:8:mail:/:/bin/false\nnobody:x:65534:65534:Kernel:/:/bin/false\n";
        let me = "root:x:0:0:root:/root:/bin/sh\nsam.harris:x:1000:1000:Samuel Harris,,,:/home/samuel:/bin/sh\n";
        pc.put("/etc/passwd", format!("{me}{people}"));
        pc.put(
            "/proc/self/mountinfo",
            "50 1 8:17 / /mnt/Family\\040Photos rw - ext4 /dev/sdb1 rw\n51 1 8:18 / /data rw - ext4 /dev/sdb2 rw\n\
                  52 1 8:19 / /var/srv/Annas\\040Stuff rw - ext4 /dev/sdb3 rw\n",
        );
        // these two aren't there at the moment
        pc.put(
            "/etc/fstab",
            "UUID=1 / ext4 defaults 0 1\nUUID=2 none swap sw 0 0\nUUID=3 /srv/Toms\\040Stuff ext4 nofail 0 0\nUUID=4 /films ext4 nofail 0 0\n",
        );
        let hide = Private::new(&pc);
        for (text, left) in [
            (
                "sudo: samuel : 3 incorrect password attempts ; TTY=pts/2 ; PWD=/home/samuel/Divorce papers ; USER=root ; COMMAND=/usr/bin/mysql -pS3cret!",
                "sudo: (hidden) : 3 incorrect password attempts ; TTY=pts/2 ; PWD=(hidden)",
            ),
            ("(root) CMD (backup --key abc)", "(root) CMD ((hidden)"),
            ("no /home/samuel/Documents/My tax return 2025.pdf", "no /home/(hidden)/(hidden)"),
            ("can't open '/home/samuel/Letter to Anna.odt' now", "can't open '/home/(hidden)/(hidden)' now"),
            ("lost ~/Documents/letter.odt: gone", "lost ~/(hidden): gone"),
            ("/home/anna/private/list.txt", "/home/(hidden)/(hidden)"),
            (
                "PAM: Authentication failure for ben from 1.2.3.4, a mail to nobody",
                "PAM: Authentication failure for (hidden) from (hidden), a mail to nobody",
            ),
            ("bend it, Benjamin and the User of the Kernel", "bend it, (hidden) and the User of the Kernel"),
            ("can't open /run/user/1000/doc/1a2b3c4d/Letter to Anna.odt: no", "can't open /run/user/1000/doc/(hidden): no"),
            ("/run/user/1000/gvfs/smb-share:server=annas-nas,share=family/Divorce/Letter.odt", "/run/user/1000/gvfs/(hidden)"),
            ("'/run/user/1000/kio-fuse-AbCdEf/smb/anna@annas-nas/family/Divorce.odt' no", "'/run/user/1000/kio-fuse-AbCdEf/(hidden)' no"),
            ("can't open '/tmp/mozilla_samuel0/Payslip March.pdf'", "can't open '/tmp/(hidden)'"),
            ("/var/tmp/a b: no, /tmp/.X11-unix/X0, /run/user/1000/bus", "/var/tmp/(hidden): no, /tmp/.X11-unix/X0, /run/user/1000/bus"),
            ("1 failed: openvpn-client@kanzlei-meyer.service", "1 failed: openvpn-client@(hidden).service"),
            ("wg-quick@kanzlei.service: Failed with result 'exit-code'.", "wg-quick@(hidden).service: Failed with result 'exit-code'."),
            (r"netctl@wlp3s0\x2dMeyers\x20Wifi.service failed", "netctl@(hidden).service failed"),
            ("autossh@nas.meyer.example.service, rclone@onedrive-anna.timer", "autossh@(hidden).service, rclone@(hidden).timer"),
            (
                "getty@tty1.service user@1000.service systemd-coredump@3-41-0.service",
                "getty@tty1.service user@1000.service systemd-coredump@3-41-0.service",
            ),
            ("wg-quick@enp5s0.service x@vpn.meyer.socket", "wg-quick@enp5s0.service x@(hidden).socket"),
            ("modprobe@loop.service netctl@enp5s0.service x@dev-sda1.service", "modprobe@loop.service netctl@enp5s0.service x@dev-sda1.service"),
            ("/mnt/Family Photos is 97% full, /data 3%", "/mnt/(hidden) is 97% full, /data 3%"),
            ("read /mnt/Family Photos/Kids 1.jpg: no", "read /mnt/(hidden)/(hidden): no"),
            ("read /mnt/Family Photos1/Divorce/Letter.odt: no", "read /mnt/(hidden)/(hidden): no"),
            ("read /srv/Toms Stuff-old/Divorce/Letter.odt", "read /srv/(hidden)/(hidden)"),
            ("run-media-samuel-Kids\\x20Photos.mount: failed", "run-media-(hidden).mount: failed"),
            ("logname=sam.harris user=sam.harris, Samuel Harris", "logname=(hidden) user=(hidden), (hidden)"),
            (
                "failed authorization with target iqn.2004-04.com.qnap:ts-431:iscsi.annas-backup.f3a1b2, 5",
                "failed authorization with target (hidden), 5",
            ),
            ("samuels-laptop, samuelsson", "(hidden)-laptop, samuelsson"),
            ("added 'ssid' value 'Samuel's Home'", "added 'ssid' value (hidden)"),
            ("associated to FRITZ!Box 7590 AB", "associated to (hidden)"),
            ("https://bob:hunter2@nas/dav failed", "https://(hidden)@nas/(hidden) failed"),
            ("https://example.org?token=abc", "https://example.org?(hidden)"),
            ("anna@localhost: 2001:db8:1:2::/64 FE80::1", "(hidden): (hidden) (hidden)"),
            ("Anna's iPhone: connect failed. It's off", "(hidden)'s iPhone: connect failed. It's off"),
            ("~/.local/share/Trash/files/My letter.odt", "~/.local/share/Trash/files/(hidden)"),
            ("sshd: from 203.0.113.9 port 22, on 127.0.0.1", "sshd: from (hidden) port 22, on 127.0.0.1"),
            ("mail to sam.h@example.org failed", "mail to (hidden) failed"),
            ("user@1000.service: Failed", "user@1000.service: Failed"),
            ("GET https://example.org/me?token=abc 404", "GET https://example.org/(hidden) 404"),
            ("activated connection 'Samuels Home'", "activated connection (hidden)"),
            ("SSID=\"My Net\" lost", "SSID=(hidden) lost"),
            ("can't open /home/samuel/Documents/letter.odt: no", "can't open /home/(hidden)/(hidden): no"),
            ("in /home/samuel/.config/app/x.conf", "in /home/(hidden)/.config/app/x.conf"),
            ("blue-whale kernel: ok 595.58.3.0", "(hidden) kernel: ok 595.58.3.0"),
            ("version 1.24.3", "version 1.24.3"),
            (r"Timed out waiting for device dev-disk-by\x2dlabel-Anna.device", "Timed out waiting for device dev-disk-by-label-(hidden).device"),
            (r"dev-disk-by\x2did-ata\x2dDISK_SSD_1TB_S5XNSERIAL123.device: no", "dev-disk-by-id-(hidden).device: no"),
            (r"systemd-fsck@dev-disk-by\x2duuid-6D3F\x2d1234.service", "systemd-fsck@dev-disk-by-uuid-(hidden).service"),
            (r"systemd-cryptsetup@luks\x2d0f1e2d3c\x2d4b5a\x2d6978\x2d8796\x2da5b4c3d2e1f0.service", "systemd-cryptsetup@luks-(hidden).service"),
            ("1 failed: mnt-Family Photos.mount", "1 failed: mnt-(hidden).mount"),
            ("2 failed: run-media-samuel-Anna backup.mount, x.service", "2 failed: run-media-(hidden).mount, x.service"),
            ("app: can't open /data/Divorce/Letter to Anna.odt: no space", "app: can't open /data/(hidden): no space"),
            ("in '/data/.cache/x', /opt/database/y", "in '/data/.cache/x', /opt/database/y"),
            ("/srv/Annas Stuff is 97% full", "/srv/(hidden) is 97% full"),
            ("app: can't open /var/srv/Annas Stuff/Divorce/Letter.odt: no space", "app: can't open /var/srv/(hidden)/(hidden): no space"),
            ("Failed to mount srv-Toms\\x20Stuff.mount - /srv/Toms Stuff.", "Failed to mount srv-(hidden).mount - /srv/(hidden)."),
            ("no /films/Our holiday.mp4", "no /films/(hidden)"),
            (
                "vpn[0x55d1c0a8,1b1f,\"Kanzlei Meyer\"]: secrets: failed to request VPN secrets #3",
                "vpn[0x55d1c0a8,1b1f,(hidden)]: secrets: failed to request VPN secrets #3",
            ),
            ("vpn-connection[0x55d1c0a8,1b1f,\"Kanzlei Meyer\",0]: no", "vpn-connection[0x55d1c0a8,1b1f,(hidden),0]: no"),
            (r"CIFS: VFS: \\annas-nas\Family Photos BAD_NETWORK_NAME", r"CIFS: VFS: \\(hidden)"),
            (r"CIFS: \\annas-nas\Family Photos: no answer", r"CIFS: \\(hidden): no answer"),
            ("mount error(2): //nas.local/Kids 2024", "mount error(2): //(hidden)"),
            (
                "mount.nfs: access denied by server while mounting annas-nas:/srv/family",
                "mount.nfs: access denied by server while mounting (hidden):/(hidden)",
            ),
            ("error:/usr/lib/libx.so is gone, see https://example.org", "error:/usr/lib/libx.so is gone, see https://example.org"),
        ] {
            assert_eq!(hide.hide(text), left);
        }
    }

    #[test]
    fn no_answer_is_not_no_errors() {
        let (_top, pc) = pc();
        for (code, says) in [(1, "couldn't be read"), (0, "There are none.")] {
            let pc = pc.clone().programs(&[("journalctl", code, "")]);
            let all = write(&pc, &System::detect(&pc), &[], "", &[Part::Errors], &mut |_| {});
            assert!(all.contains(says), "{all}");
        }
    }

    /// Half of a password or a name doesn't look like one any more, so it has to go before the line is cut.
    #[test]
    fn nothing_stays_at_the_end_of_a_long_line() {
        let (_top, pc) = pc();
        for (secret, words) in [
            ("https://bob:hunter2secret@nas/dav failed", "hunter2"),
            ("connection 'My Home Net 5G' failed", "My Home"),
            ("from aa:bb:cc:dd:ee:0f lost", "aa:bb"),
            ("mail to anna.smith@example.org", "anna.smith"),
        ] {
            let text = secret.to_string();
            let pc = pc.clone().answers(move |cmd| {
                let long = "x".repeat(LONGEST - text.len()) + " " + &text;
                let row = format!(
                    "{{\"__REALTIME_TIMESTAMP\":\"1700000000000000\",\"MESSAGE\":\"{long}\",\"PRIORITY\":\"3\",\"SYSLOG_IDENTIFIER\":\"app\"}}\n"
                );
                Some(if cmd[0] == "journalctl" { (0, row) } else { (1, String::new()) })
            });
            let all = write(&pc, &System::detect(&pc), &[], "", &[Part::Errors], &mut |_| {});
            assert!(all.contains("app: xxxx") && !all.contains(words), "{all}");
        }
    }

    #[test]
    fn answers_that_nobody_understood_are_in_it() {
        let (_top, pc) = pc();
        odd::note_with(&pc, &["DRIVES"], "lsblk --json", "lsblk", "9.1".into(), "/home/samuel/x\n");
        let all = write(&pc, &System::detect(&pc), &[], "", &[Part::System], &mut |_| {});
        assert!(all.contains("Answers that Tux Crew didn't understand:\nutil-linux 9.1: lsblk --json\n    /home/(hidden)/(hidden)"), "{all}");
    }

    #[test]
    fn one_text_with_what_was_asked_for() {
        let (_top, pc) = pc();
        let pc = pc.answers(|cmd| {
            let log = "{\"__REALTIME_TIMESTAMP\":\"1700000000000000\",\"MESSAGE\":\"can't reach 203.0.113.9\",\"PRIORITY\":\"3\",\"SYSLOG_IDENTIFIER\":\"app\"}\n";
            Some(if cmd[0] == "journalctl" && cmd.contains(&"-b") { (0, log.into()) } else { (1, String::new()) })
        });
        let system = System::detect(&pc);
        let mut heard = vec![];
        let all = write(&pc, &system, &[], "  It hangs.\n", &Part::ALL, &mut |part| heard.push(part.to_string()));
        assert_eq!(heard.len(), 5);
        assert!(all.starts_with("Tux Crew ") && all.contains("\n==== The problem ====\nIt hangs.\n\n==== The PC and its system ====\n"), "{all}");
        assert!(all.contains("app: can't reach (hidden)\n") && all.contains("there was no check-up in the last days"), "{all}");
        assert!(!all.contains("samuel") && !all.contains("whale"), "{all}");
        let less = write(&pc, &system, &[], "", &[Part::Errors], &mut |_| {});
        assert_eq!(less.matches("====").count(), 2, "{less}");
    }
}
