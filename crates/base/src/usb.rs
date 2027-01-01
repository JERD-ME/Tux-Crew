// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! USBGuard, which only lets USB devices work that somebody has allowed. It writes devices and rules in a language of its own, one per line.

use crate::text::printable;

/// The devices, the rules, and whether it runs.
pub const LOOK: &str = "look-usb";
/// usb on | usb off | usb device <number> <hash> <allow|block> <once|always> | usb forget <number> <rule in base64>
pub const ACTION: &str = "usb";
pub const PROGRAM: &str = "usbguard";
pub const UNIT: &str = "usbguard.service";

/// Words that can stand before several values.
const HOW: [&str; 7] = ["all-of", "one-of", "none-of", "equals", "equals-ordered", "match-all", "one-of-ordered"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Allow,
    /// It stays connected, but no program can use it.
    Block,
    /// The PC acts as if it wasn't there at all.
    Reject,
}

/// A device, or a rule for devices: `3: allow id 046d:c31c serial "" name "Keyboard" hash "..." with-interface { 03:01:01 03:00:00 }`
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub number: Option<u32>,
    pub target: Target,
    /// Each condition with its value, as they are written.
    pub parts: Vec<(String, String)>,
}

/// Where the first value of this text ends: a word, a text in quotes, or several in braces.
fn value(text: &str) -> Option<usize> {
    let mut quoted = false;
    let mut skip = false;
    let mut deep = 0;
    for (at, c) in text.char_indices() {
        match c {
            _ if skip => skip = false,
            '\\' if quoted => skip = true,
            '"' => quoted = !quoted,
            _ if quoted => {}
            '{' | '(' => deep += 1,
            '}' | ')' => deep -= 1,
            ' ' if deep == 0 => return Some(at),
            _ => {}
        }
    }
    (!quoted && deep == 0).then_some(text.len())
}

/// The single values of a condition: one, or several in braces. None: they stand behind a word that turns their meaning round.
fn values(text: &str) -> Option<Vec<&str>> {
    let (how, all) = text.split_once(' ').filter(|(how, _)| HOW.contains(how)).unwrap_or(("", text));
    let mut rest = all.trim().strip_prefix('{').and_then(|all| all.strip_suffix('}')).unwrap_or(all).trim();
    let mut found = vec![];
    while !rest.is_empty() {
        let end = value(rest)?;
        found.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    (how != "none-of").then_some(found)
}

/// "08:*:*" fits to "08:06:50".
fn fits(wanted: &str, is: &str) -> bool {
    let (mut wanted, mut is) = (wanted.split(':'), is.split(':'));
    loop {
        match (wanted.next(), is.next()) {
            (None, None) => return true,
            (Some(one), Some(other)) if one == "*" || one.eq_ignore_ascii_case(other) => {}
            _ => return false,
        }
    }
}

/// The text inside of the quotes.
fn plain(text: &str) -> String {
    let inner = text.strip_prefix('"').and_then(|text| text.strip_suffix('"')).unwrap_or(text);
    let mut bytes = vec![];
    let mut rest = inner.bytes();
    while let Some(b) = rest.next() {
        match b {
            b'\\' => match rest.next() {
                Some(b'x') => {
                    let digits: String = rest.by_ref().take(2).map(char::from).collect();
                    bytes.extend(u8::from_str_radix(&digits, 16));
                }
                Some(b) => bytes.push(b),
                None => {}
            },
            b => bytes.push(b),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Rule {
    pub fn of(line: &str) -> Option<Rule> {
        let line = line.trim();
        let (number, line) = match line.split_once(": ") {
            Some((number, rest)) if number.bytes().all(|b| b.is_ascii_digit()) => (Some(number.parse().ok()?), rest.trim()),
            _ => (None, line),
        };
        let (target, mut rest) = line.split_once(' ').unwrap_or((line, ""));
        let target = match target {
            "allow" => Target::Allow,
            "block" => Target::Block,
            "reject" => Target::Reject,
            _ => return None,
        };
        let mut parts = vec![];
        while !rest.trim_start().is_empty() {
            rest = rest.trim_start();
            // the number of a device can stand right behind the target, without a name
            let (name, more) =
                if rest.starts_with(|c: char| c.is_ascii_hexdigit()) && rest.get(4..5) == Some(":") { ("id", rest) } else { rest.split_once(' ')? };
            let more = more.trim_start();
            // "with-interface one-of { ... }"
            let how = HOW.iter().find(|how| more.split(' ').next() == Some(how));
            let from = how.map_or(0, |how| more[how.len()..].len() - more[how.len()..].trim_start().len() + how.len());
            let end = from + value(&more[from..])?;
            parts.push((name.to_string(), more[..end].to_string()));
            rest = &more[end..];
        }
        Some(Rule { number, target, parts })
    }

    fn part(&self, name: &str) -> &str {
        self.parts.iter().find(|(one, _)| one == name).map_or("", |(_, value)| value)
    }

    /// One of id, name, serial, hash and via-port, for people to read. The device itself says what it is called.
    pub fn text(&self, name: &str) -> String {
        printable(&plain(self.part(name)), 200)
    }

    /// What it can do: the numbers of its interfaces, such as 03:01:01 for a keyboard.
    pub fn kinds(&self) -> Vec<&str> {
        self.part("with-interface").split([' ', '{', '}']).filter(|kind| kind.len() == 8 && kind.as_bytes()[2] == b':').collect()
    }

    pub fn has_kind(&self, start: &str) -> bool {
        self.kinds().iter().any(|kind| kind.starts_with(start))
    }

    /// The part of the PC itself that all other devices are connected to. Any device can call itself that, but the kernel says where it is.
    pub fn is_controller(&self) -> bool {
        self.text("via-port").starts_with("usb") && self.has_kind("09:")
    }

    /// Without it, nobody can answer a question on this PC any more, or others behind it are cut off, too. A keyboard can also come by Bluetooth.
    pub fn is_needed(&self) -> bool {
        self.has_kind("03:") || self.has_kind("09:") || self.has_kind("e0:")
    }

    /// Could this rule be about that device? Also yes where its words don't say so clearly.
    pub fn could_be(&self, device: &Rule) -> bool {
        self.parts.iter().all(|(name, value)| match (name.as_str(), values(value)) {
            ("id", Some(all)) => all.iter().any(|one| fits(one, device.part("id"))),
            ("with-interface", Some(all)) => all.iter().any(|one| device.kinds().iter().any(|kind| fits(one, kind))),
            ("hash" | "serial" | "name", Some(all)) => all.iter().any(|one| plain(one) == plain(device.part(name))),
            _ => true, // where it is connected can change, and there are conditions about the time and other devices
        })
    }

    /// Does it let this device in, which has the same hash, wherever it is plugged in from now on, or at least where it is now?
    pub fn lets_in(&self, device: &Rule) -> bool {
        let is_same = |name: &str, value: &str| !device.part(name).is_empty() && plain(value) == plain(device.part(name));
        self.target == Target::Allow
            && self
                .parts
                .iter()
                .all(|(name, value)| ["id", "serial", "name", "hash", "with-interface", "label"].contains(&name.as_str()) || is_same(name, value))
    }

    /// A rule for one device, wherever it is plugged in.
    pub fn lasting(&self) -> String {
        let own = ["id", "serial", "name", "hash", "with-interface"].iter().filter(|name| !self.part(name).is_empty());
        own.fold(String::from("allow"), |all, name| format!("{all} {name} {}", self.part(name)))
    }

    /// The rule as it was written, without its number.
    pub fn line(&self) -> String {
        let target = match self.target {
            Target::Allow => "allow",
            Target::Block => "block",
            Target::Reject => "reject",
        };
        self.parts.iter().fold(String::from(target), |all, (name, value)| format!("{all} {name} {value}"))
    }
}

/// Could this be the fingerprint that USBGuard has for a device?
pub fn is_hash(text: &str) -> bool {
    (20..=100).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: &str = r#"12: block id 0627:0001 serial "28754-0000:00:06.0-1" name "QEMU \"USB\" Tastat\xc3\xbcr" hash "TOmc+aFkl1i4MGqFHXPNnQk5aQXqWxKRmrjAoT0cNEI=" parent-hash "ZZty=" via-port "1-1" with-interface { 03:01:01 03:00:00 } with-connect-type "unknown""#;

    #[test]
    fn a_device() {
        let keys = Rule::of(KEYS).unwrap();
        assert_eq!((keys.number, keys.target), (Some(12), Target::Block));
        assert_eq!((keys.text("id"), keys.text("name"), keys.text("via-port")), ("0627:0001".into(), "QEMU \"USB\" Tastatür".into(), "1-1".into()));
        assert_eq!(keys.kinds(), ["03:01:01", "03:00:00"]);
        assert!(keys.is_needed() && !keys.is_controller() && is_hash(&keys.text("hash")));
        assert_eq!(
            keys.lasting(),
            r#"allow id 0627:0001 serial "28754-0000:00:06.0-1" name "QEMU \"USB\" Tastat\xc3\xbcr" hash "TOmc+aFkl1i4MGqFHXPNnQk5aQXqWxKRmrjAoT0cNEI=" with-interface { 03:01:01 03:00:00 }"#
        );
        assert_eq!(format!("12: {}", keys.line()), KEYS);
        let main =
            |port: &str, kind: &str| Rule::of(&format!("1: allow id 1d6b:0104 via-port \"{port}\" with-interface {kind}")).unwrap().is_controller();
        assert!(main("usb1", "09:00:00") && !main("1-1", "09:00:00") && !main("1-1", "03:01:01"), "a device can call itself what it wants");
        assert!(Rule::of("allow id 8087:0029 with-interface { e0:01:01 e0:01:01 }").unwrap().is_needed(), "a keyboard can be behind it");
        assert_eq!(Rule::of(r#"allow name "x\x0aFrom now on\x1b[2J""#).unwrap().text("name"), "x From now on [2J");
    }

    #[test]
    fn a_rule_and_a_device() {
        let keys = Rule::of(KEYS).unwrap();
        let could = |rule: &str| Rule::of(rule).unwrap().could_be(&keys);
        for yes in [
            "allow",
            "allow id 0627:0001",
            "allow 0627:*",
            "allow id one-of { 1234:5678 0627:0001 }",
            "allow with-interface one-of { 03:00:01 03:01:01 }",
            "allow with-interface equals { 03:*:* }",
            r#"allow name "QEMU \"USB\" Tastat\xc3\xbcr" with-interface { 03:01:01 03:00:00 }"#,
            r#"allow hash { "x" "TOmc+aFkl1i4MGqFHXPNnQk5aQXqWxKRmrjAoT0cNEI=" }"#,
            r#"allow via-port "2-1""#,
            "allow with-interface none-of { 08:*:* }",
            "allow id 0627:0001 if localtime(08:00-17:00)",
        ] {
            assert!(could(yes), "{yes}");
        }
        for no in ["allow id 0627:0002", "allow 1234:*", "allow with-interface { 08:*:* }", r#"allow name "QEMU""#, r#"allow id 0627:0001 hash "x""#]
        {
            assert!(!could(no), "{no}");
        }
    }

    #[test]
    fn rules() {
        let all = |line: &str| Rule::of(line).map(|rule| (rule.number, rule.parts.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>()));
        assert_eq!(all("allow"), Some((None, vec![])));
        assert_eq!(all("reject 1234:*"), Some((None, vec!["id=1234:*".into()])));
        assert_eq!(
            all("7: allow with-interface one-of { 08:*:* 03:*:* } if !allowed-matches(with-interface one-of { 03:00:01 })"),
            Some((Some(7), vec!["with-interface=one-of { 08:*:* 03:*:* }".into(), "if=!allowed-matches(with-interface one-of { 03:00:01 })".into()]))
        );
        for bad in ["", "# x", "match id 1:2", "allow id", "allow name \"x", "allow with-interface { 03:01:01"] {
            assert_eq!(Rule::of(bad), None, "{bad}");
        }
        assert!(!["", "a", "TOmc aFkl1i4MGqFHXPNnQk5aQXq", "TOmc'aFkl1i4MGqFHXPNnQk5aQXq"].iter().any(|text| is_hash(text)));
    }
}
