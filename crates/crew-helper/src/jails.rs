// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The files in which fail2ban is told what it watches. This app only ever writes one of its own.

use std::collections::BTreeMap;
use std::path::Path;

use crew_base::bans::{FILE, FOLDER, Range, is_jail};
use crew_base::pc::Pc;

const PLACE: &str = "/etc/fail2ban";
const ALL: &str = "DEFAULT";
/// What our own file begins with.
const HEAD: &str = "# Written by Tux Crew. It is read after all other files here, so what stands in it counts.\n";
/// Begins a line in it with the addresses that somebody added in this app. Behind "ignoreip" they stand with those of the other files.
const ADDED: &str = "# Never blocked, set in Tux Crew:";
const NEVER: &str = "ignoreip";

/// Sections, each with its settings.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Settings(BTreeMap<String, BTreeMap<String, String>>);

impl Settings {
    /// Takes in the text of a file. What is in it counts more than what was there before.
    fn take(&mut self, text: &str) {
        let (mut section, mut key, mut deep) = (String::new(), None::<String>, 0);
        for line in text.lines() {
            let bare = without_note(line);
            if bare.is_empty() {
                continue; // a value can go on behind it
            }
            let indent = line.len() - line.trim_start().len();
            if key.is_some() && indent > deep {
                if let Some(value) = key.as_ref().and_then(|key| self.0.get_mut(&section)?.get_mut(key)) {
                    value.push('\n');
                    value.push_str(bare);
                }
                continue;
            }
            (key, deep) = (None, indent);
            if let Some(name) = bare.strip_prefix('[').and_then(|rest| rest.split(']').next()) {
                section = name.into();
                self.0.entry(section.clone()).or_default();
            } else if let Some(at) = bare.find(['=', ':']).filter(|_| !section.is_empty()) {
                let name = bare[..at].trim().to_ascii_lowercase();
                self.0.entry(section.clone()).or_default().insert(name.clone(), bare[at + 1..].trim().into());
                key = Some(name);
            }
        }
    }

    /// As it stands there, without looking up what it is made of.
    fn bare(&self, section: &str, key: &str) -> Option<&String> {
        self.0.get(section)?.get(key)
    }

    fn set(&mut self, section: &str, key: &str, value: impl Into<String>) {
        self.0.entry(section.into()).or_default().insert(key.into(), value.into());
    }

    /// With all that it is made of: "%(sshd_log)s" stands for another setting.
    fn value(&self, section: &str, key: &str) -> Option<String> {
        self.whole(section, self.bare(section, key).or_else(|| self.bare(ALL, key))?, 8)
    }

    fn whole(&self, section: &str, text: &str, deep: u8) -> Option<String> {
        let mut rest = text;
        let mut all = String::new();
        while let Some((before, after)) = rest.split_once("%(") {
            let (name, after) = after.split_once(")s")?;
            all.push_str(before);
            let value = match name {
                "__name__" => section.to_string(),
                _ if deep == 0 => return None,
                _ => self.whole(section, self.bare(section, name).or_else(|| self.bare(ALL, name))?, deep - 1)?,
            };
            all.push_str(&value);
            rest = after;
        }
        all.push_str(rest);
        Some(all)
    }

    fn text(&self, never: &[Range]) -> String {
        let mut all = HEAD.to_string();
        if !never.is_empty() {
            all += &format!("{ADDED} {}\n", words(never));
        }
        let mut names: Vec<&String> = self.0.keys().filter(|name| !self.0[*name].is_empty()).collect();
        names.sort_by_key(|name| *name != ALL);
        for name in names {
            all += &format!("\n[{name}]\n");
            for (key, value) in &self.0[name] {
                all += &format!("{key} = {}\n", value.replace('\n', "\n    "));
            }
        }
        all
    }
}

/// A line without what is only for people. fail2ban takes a ";" for the start of that when there is a space before it.
fn without_note(line: &str) -> &str {
    if line.trim_start().starts_with('#') {
        return "";
    }
    let note = line.char_indices().filter(|(_, c)| *c == ';').map(|(at, _)| at).find(|at| *at == 0 || line[..*at].ends_with(char::is_whitespace));
    line[..note.unwrap_or(line.len())].trim()
}

fn words(all: &[Range]) -> String {
    all.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ")
}

/// A file with those that it names before and after itself. fail2ban also reads the ones with ".local" next to what is named there.
fn with_parts(pc: &Pc, all: &mut Settings, file: &Path, deep: u8) {
    with_own_parts(pc, all, file, deep);
    if deep < DEEP && file.extension().is_some_and(|end| end != "local") {
        with_own_parts(pc, all, &file.with_extension("local"), deep);
    }
}

/// So far files can name files.
const DEEP: u8 = 4;

fn with_own_parts(pc: &Pc, all: &mut Settings, file: &Path, deep: u8) {
    let Some(text) = pc.read(file) else { return };
    let mut own = Settings::default();
    own.take(&text);
    let parts = |key: &str| -> Vec<String> {
        let names = own.bare("INCLUDES", key).map(String::as_str).unwrap_or_default();
        names.split_whitespace().filter(|name| !name.contains('/') && deep > 0).map(String::from).collect()
    };
    let folder = file.parent().unwrap_or(Path::new(PLACE));
    parts("before").iter().for_each(|name| with_parts(pc, all, &folder.join(name), deep - 1));
    all.take(&text);
    parts("after").iter().for_each(|name| with_parts(pc, all, &folder.join(name), deep - 1));
}

/// What all files but ours say, in the order in which fail2ban reads them.
pub fn theirs(pc: &Pc) -> Settings {
    let mut all = Settings::default();
    let more = |end: &str| {
        let mut names: Vec<_> = pc.list(FOLDER).iter().map(|file| pc.shown(file)).filter(|file| file.to_string_lossy().ends_with(end)).collect();
        names.retain(|file| file.file_name().is_some_and(|name| name != FILE));
        names.sort();
        names
    };
    let one = |name: &str| vec![Path::new(PLACE).join(name)];
    for file in [one("jail.conf"), more(".conf"), one("jail.local"), more(".local")].concat() {
        with_parts(pc, &mut all, &file, DEEP);
    }
    all
}

fn our_text(pc: &Pc) -> String {
    pc.read(Path::new(FOLDER).join(FILE)).unwrap_or_default()
}

pub fn ours(pc: &Pc) -> Settings {
    let mut own = Settings::default();
    own.take(&our_text(pc));
    own
}

/// The jails that this app has told something.
pub fn changed(pc: &Pc) -> Vec<String> {
    let has_more = |(name, settings): (String, BTreeMap<String, String>)| settings.keys().any(|key| key != NEVER).then_some(name);
    ours(pc).0.into_iter().filter_map(has_more).filter(|name| is_jail(name)).collect()
}

/// Is there anything that this jail could read on this PC?
fn has_something(pc: &Pc, all: &Settings, name: &str) -> bool {
    let is_there = |path: &str| match path.rsplit_once('/') {
        Some((folder, file)) if file.contains('*') && !folder.contains('*') => {
            let (begin, end) = (file.split('*').next().unwrap_or_default(), file.rsplit('*').next().unwrap_or_default());
            pc.list(folder).iter().filter_map(|file| file.file_name()?.to_str()).any(|name| name.starts_with(begin) && name.ends_with(end))
        }
        _ => path.starts_with('/') && pc.exists(path),
    };
    let first = name.split(['-', '.', '_']).next().unwrap_or(name);
    let runs_here = pc.have(first) || pc.exists(format!("/usr/lib/systemd/system/{first}.service")) || pc.exists(format!("/usr/sbin/{first}"));
    match all.value(name, "backend").as_deref() {
        // the log of all services has it
        Some(backend) if backend.starts_with("systemd") => runs_here,
        _ => all.value(name, "logpath").is_some_and(|paths| paths.split_whitespace().any(is_there)),
    }
}

/// The jails that could watch something on this PC. Which of them are on, fail2ban itself knows better.
pub fn useful(pc: &Pc) -> Vec<String> {
    let mut all = theirs(pc);
    ours(pc).0.into_iter().for_each(|(name, settings)| all.0.entry(name).or_default().extend(settings));
    let mut names: Vec<String> = all.0.keys().filter(|name| is_jail(name) && has_something(pc, &all, name)).cloned().collect();
    names.sort_by_key(|name| (name != "sshd", name.clone()));
    names
}

/// The addresses that this app added to those that are never blocked.
pub fn never(pc: &Pc) -> Vec<Range> {
    our_text(pc).lines().filter_map(|line| line.strip_prefix(ADDED)).flat_map(str::split_whitespace).filter_map(Range::of).collect()
}

/// What a jail is told by this app.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub tries: u32,
    /// Seconds.
    pub within: u64,
    /// Seconds. None: for ever.
    pub lasts: Option<u64>,
}

/// Our file. What counts for "ignoreip" is only its last line, so the lists of the other files have to stand in it, too: that of all jails, and those
/// of the ones that have their own. None: there is nothing to say.
fn file(pc: &Pc, mut own: Settings, never: &[Range]) -> Option<String> {
    own.0.values_mut().for_each(|settings| drop(settings.remove(NEVER)));
    if !never.is_empty() {
        let (theirs, more) = (theirs(pc), words(never));
        let lists = theirs.0.iter().filter_map(|(name, settings)| Some((name, settings.get(NEVER)?)));
        let mut places: BTreeMap<&str, &str> = lists.map(|(name, list)| (name.as_str(), list.as_str())).collect();
        places.entry(ALL).or_default();
        places.iter().for_each(|(name, list)| own.set(name, NEVER, format!("{list} {more}").trim()));
    }
    own.0.retain(|_, settings| !settings.is_empty());
    (!own.0.is_empty()).then(|| own.text(never))
}

/// Our file with other addresses that are never blocked.
pub fn with_never(pc: &Pc, never: &[Range]) -> Option<String> {
    file(pc, ours(pc), never)
}

/// The lists of the other files have changed since ours was written, and ours still counts.
pub fn is_old(pc: &Pc) -> bool {
    let mut now = Settings::default();
    now.take(&with_never(pc, &never(pc)).unwrap_or_default());
    let lists = |all: &Settings| all.0.iter().filter_map(|(name, settings)| Some((name.clone(), settings.get(NEVER)?.clone()))).collect::<Vec<_>>();
    lists(&now) != lists(&ours(pc))
}

/// "1h" in seconds. None: written in another way.
fn seconds(text: &str) -> Option<i64> {
    let end = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[end.len()..] {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        "w" => 604_800,
        _ => return None,
    };
    end.parse::<i64>().ok()?.checked_mul(unit)
}

/// Our file with a jail turned on or off, and its limits if there are new ones. What the other files say as well is left out, so that they go on
/// counting for it.
pub fn with_jail(pc: &Pc, name: &str, on: bool, limits: Option<Limits>) -> Option<String> {
    let (mut own, theirs) = (ours(pc), theirs(pc));
    let mut set = |key: &str, value: String, is_same: &dyn Fn(&str) -> bool| {
        own.set(name, key, value);
        if theirs.value(name, key).is_some_and(|text| is_same(text.trim())) {
            own.0.entry(name.into()).or_default().remove(key);
        }
    };
    set("enabled", on.to_string(), &|text| matches!(&text.to_ascii_lowercase()[..], "true" | "yes" | "on" | "1") == on);
    if let Some(limits) = limits {
        let lasts = limits.lasts.map_or(-1, |seconds| seconds as i64);
        for (key, value) in [("maxretry", i64::from(limits.tries)), ("findtime", limits.within as i64), ("bantime", lasts)] {
            set(key, value.to_string(), &|text| seconds(text) == Some(value));
        }
    }
    file(pc, own, &never(pc))
}

/// Our file without a word about this jail: what the other files say counts again.
pub fn without(pc: &Pc, name: &str) -> Option<String> {
    let mut own = ours(pc);
    own.0.remove(name);
    file(pc, own, &never(pc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const OUR_FILE: &str = "/etc/fail2ban/jail.d/zz-tux-crew.local";
    const MAIN: &str = "[INCLUDES]\n#before = paths-distro.conf\nbefore = paths-debian.conf\n\n[DEFAULT]\n# \"ignoreip\" can be a list\nbackend = auto\nenabled = false\nignorecommand =\naction_mw = %(action_)s\n            %(mta)s-whois[name=x]\n\n[sshd]\nlogpath = %(sshd_log)s\nbackend = %(sshd_backend)s\n\n[nginx-http-auth]\nlogpath = %(nginx_error_log)s\n\n[apache-auth]\nlogpath  = %(apache_error_log)s\n\n[postfix]\nbackend = %(postfix_backend)s\nlogpath = %(postfix_log)s\n\n[recidive]\nlogpath  = /var/log/fail2ban.log\n\n[odd]\nlogpath = %(nothing)s\n[circle]\nlogpath = %(logpath)s\n";
    const PATHS: &str = "[INCLUDES]\nbefore = paths-common.conf\nafter = paths-overrides.local\n[DEFAULT]\nsshd_backend = systemd\n";
    const COMMON: &str = "[DEFAULT]\nsshd_log = %(syslog_authpriv)s\nsyslog_authpriv = /var/log/auth.log\nsshd_backend = auto\npostfix_backend = systemd\nnginx_error_log = /var/log/nginx/error.log\napache_error_log = /var/log/apache2/*error.log\n                  /var/log/other.log\n";

    fn bench() -> Bench {
        let b = Bench::new();
        b.pc.put("/etc/fail2ban/jail.conf", MAIN);
        b.pc.put("/etc/fail2ban/paths-debian.conf", PATHS);
        b.pc.put("/etc/fail2ban/paths-common.conf", COMMON);
        b
    }

    #[test]
    fn what_can_be_watched_here() {
        let b = bench();
        assert_eq!(useful(&b.pc), Vec::<String>::new());
        b.pc.put("/usr/sbin/sshd", "");
        assert_eq!(useful(&b.pc), ["sshd"]);
        b.pc.put("/var/log/apache2/site-error.log", "");
        b.pc.put("/var/log/fail2ban.log", "");
        assert_eq!(useful(&b.pc), ["sshd", "apache-auth", "recidive"]);
        b.pc.put("/usr/lib/systemd/system/postfix.service", "");
        b.pc.put("/etc/fail2ban/jail.d/own.local", "[mine]\nlogpath = /var/log/other.log\n");
        b.pc.put("/var/log/other.log", "");
        assert_eq!(useful(&b.pc), ["sshd", "apache-auth", "mine", "postfix", "recidive"]);
    }

    #[test]
    fn what_the_admin_adds_to_the_paths() {
        let b = bench();
        b.pc.put("/etc/fail2ban/paths-debian.local", "[DEFAULT]\nsshd_log = /srv/log/auth.log\n");
        assert_eq!(theirs(&b.pc).value("sshd", "logpath").unwrap(), "/srv/log/auth.log");
        assert_eq!(theirs(&b.pc).value("sshd", "backend").unwrap(), "systemd");
    }

    #[test]
    fn the_last_file_counts() {
        let b = bench();
        b.pc.put("/etc/fail2ban/jail.local", "[sshd]\nbackend: polling\nbantime = 1h\n");
        b.pc.put("/etc/fail2ban/jail.d/b.conf", "[sshd]\nbantime = 2h\nport = 22\n");
        b.pc.put("/etc/fail2ban/jail.d/a.local", "[sshd]\nport = 2222\n");
        b.pc.put("/etc/fail2ban/jail.d/zz-tux-crew.local", "[sshd]\nport = 1\n");
        let all = theirs(&b.pc);
        assert_eq!(all.value("sshd", "backend").unwrap(), "polling");
        assert_eq!(all.value("sshd", "bantime").unwrap(), "1h");
        assert_eq!(all.value("sshd", "port").unwrap(), "2222");
        assert_eq!(all.value("sshd", "logpath").unwrap(), "/var/log/auth.log");
        assert_eq!(all.value("odd", "logpath"), None);
        assert_eq!(all.value("circle", "logpath"), None);
    }

    #[test]
    fn addresses_that_are_never_blocked() {
        let b = bench();
        let ranges = |texts: &[&str]| texts.iter().filter_map(|text| Range::of(text)).collect::<Vec<_>>();
        assert_eq!(never(&b.pc), []);
        let text = with_never(&b.pc, &ranges(&["203.0.113.7"])).unwrap();
        assert_eq!(text, format!("{HEAD}{ADDED} 203.0.113.7\n\n[DEFAULT]\nignoreip = 203.0.113.7\n"));
        // others have a list, and one jail has another one
        b.pc.put("/etc/fail2ban/jail.local", "[DEFAULT]\nignoreip = 127.0.0.1/8 ::1\n   192.0.2.0/24\n[recidive]\nignoreip = %(mine)s\n");
        let text = with_never(&b.pc, &ranges(&["203.0.113.7", "198.51.100.0/24"])).unwrap();
        let more = "203.0.113.7 198.51.100.0/24";
        assert_eq!(
            text,
            format!(
                "{HEAD}{ADDED} {more}\n\n[DEFAULT]\nignoreip = 127.0.0.1/8 ::1\n    192.0.2.0/24 {more}\n\n[recidive]\nignoreip = %(mine)s {more}\n"
            )
        );
        b.pc.put(OUR_FILE, text);
        assert_eq!(never(&b.pc), ranges(&["203.0.113.7", "198.51.100.0/24"]));
        assert_eq!(with_never(&b.pc, &[]), None);
        // what else stands in our file stays
        b.pc.put(OUR_FILE, with_jail(&b.pc, "sshd", true, None).unwrap());
        assert_eq!((never(&b.pc).len(), is_old(&b.pc)), (2, false));
        assert_eq!(with_never(&b.pc, &[]).unwrap(), format!("{HEAD}\n[sshd]\nenabled = true\n"));
        // the admin has another address now: ours doesn't hide that, and nothing of theirs is taken for ours
        b.pc.put("/etc/fail2ban/jail.local", "[DEFAULT]\nignoreip = 127.0.0.1/8 198.51.100.9\n");
        assert_eq!((never(&b.pc).len(), is_old(&b.pc)), (2, true));
        b.pc.put(OUR_FILE, with_never(&b.pc, &never(&b.pc)).unwrap());
        assert!(b.pc.read(OUR_FILE).unwrap().contains(&format!("\nignoreip = 127.0.0.1/8 198.51.100.9 {more}\n")) && !is_old(&b.pc));
    }

    /// As Python reads such files, with the settings of fail2ban for it.
    #[test]
    fn notes_and_empty_lines_in_a_value() {
        let b = bench();
        b.pc.put(
            "/etc/fail2ban/jail.local",
            "[DEFAULT]\nignoreip = 127.0.0.1/8 ::1 ; office\n\n    # home\n  192.0.2.1;x ;y\n\n; z\n  192.0.2.2\nbackend = a;b\n",
        );
        let text = with_never(&b.pc, &[Range::of("203.0.113.7").unwrap()]).unwrap();
        assert!(text.ends_with("ignoreip = 127.0.0.1/8 ::1\n    192.0.2.1;x\n    192.0.2.2 203.0.113.7\n"), "{text}");
        assert_eq!(theirs(&b.pc).value(ALL, "backend").unwrap(), "a;b");
        let mut deep = Settings::default();
        deep.take("[a]\n  x = 1\n  y = 2\n    3\n");
        assert_eq!((deep.value("a", "x").unwrap(), deep.value("a", "y").unwrap()), ("1".into(), "2\n3".into()));
    }

    #[test]
    fn a_jail_with_its_limits() {
        let b = bench();
        let limits = Limits { tries: 4, within: 600, lasts: Some(86400) };
        let text = with_jail(&b.pc, "sshd", true, Some(limits)).unwrap();
        assert_eq!(text, format!("{HEAD}\n[sshd]\nbantime = 86400\nenabled = true\nfindtime = 600\nmaxretry = 4\n"));
        b.pc.put(OUR_FILE, text);
        assert_eq!(changed(&b.pc), ["sshd"]);
        let text = with_jail(&b.pc, "sshd", true, Some(Limits { lasts: None, ..limits })).unwrap();
        assert!(text.contains("bantime = -1"), "{text}");
        // it is off anyway without ours
        let text = with_jail(&b.pc, "sshd", false, None).unwrap();
        assert!(!text.contains("enabled") && text.contains("maxretry = 4"), "{text}");
        assert_eq!(without(&b.pc, "sshd"), None);
    }

    #[test]
    fn what_others_say_as_well_is_left_to_them() {
        let b = bench();
        b.pc.put("/etc/fail2ban/jail.local", "[DEFAULT]\nbantime = 1d\nfindtime = 10m\nmaxretry = 5\n[sshd]\nenabled = Yes\n");
        let limits = Limits { tries: 4, within: 600, lasts: Some(86400) };
        assert_eq!(with_jail(&b.pc, "sshd", true, Some(limits)).unwrap(), format!("{HEAD}\n[sshd]\nmaxretry = 4\n"));
        assert_eq!(with_jail(&b.pc, "sshd", true, Some(Limits { tries: 5, ..limits })), None);
        assert_eq!(with_jail(&b.pc, "sshd", false, None).unwrap(), format!("{HEAD}\n[sshd]\nenabled = false\n"));
    }
}
