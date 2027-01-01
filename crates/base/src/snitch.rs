// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! OpenSnitch, which asks before a program may go online. Its service keeps one file per rule.

/// Its state and its rules.
pub const LOOK: &str = "look-snitch";
/// snitch rule <file in base64> <on|off|delete> | snitch add <allow|deny> <program in base64> [<host in base64>] | snitch default <allow|deny>
pub const ACTION: &str = "snitch";
pub const PROGRAM: &str = "opensnitchd";
pub const SETTINGS: &str = "/etc/opensnitchd/default-config.json";
pub const RULES: &str = "/etc/opensnitchd/rules";
/// As the distributions call its service.
pub const UNITS: [&str; 2] = ["opensnitch.service", "opensnitchd.service"];

/// Could a rule stand in this file? It is one in that folder, and nothing else.
pub fn is_file(name: &str) -> bool {
    name.ends_with(".json") && name.len() > 5 && name.len() <= 255 && !name.starts_with('.') && !name.chars().any(|c| c == '/' || c.is_control())
}

/// Could a server be called that? A port isn't part of its name.
pub fn is_host(name: &str) -> bool {
    let named =
        (1..=253).contains(&name.len()) && !name.starts_with(['-', '.']) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b));
    named || name.parse::<std::net::IpAddr>().is_ok()
}

/// The name of a rule, from what it is about.
pub fn name(words: &[&str]) -> String {
    let mut name = String::new();
    for c in words.join("-").chars() {
        match c {
            c if c.is_ascii_alphanumeric() => name.push(c.to_ascii_lowercase()),
            _ if name.ends_with('-') || name.is_empty() => {}
            _ => name.push('-'),
        }
    }
    let name = name.trim_end_matches('-');
    name[..name.len().min(200)].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(name(&["allow", "always", "/usr/lib/fire fox/firefox", "Example.org"]), "allow-always-usr-lib-fire-fox-firefox-example-org");
        assert!(["a.json", "000-allow-localhost.json"].iter().all(|n| is_file(n)));
        assert!(!["", ".json", "a", "../a.json", ".a.json", "a\n.json"].iter().any(|n| is_file(n)));
        assert!(["example.org", "10.0.0.1", "fe80::1"].iter().all(|n| is_host(n)));
        assert!(!["", "-x", "a b", "a/b", "ü", "example.org:443", "10.0.0.1:53"].iter().any(|n| is_host(n)));
    }
}
