// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Suricata, which compares what goes over the network with a large collection of known attacks.

/// Its state, and what it has found.
pub const LOOK: &str = "look-suricata";
/// suricata rules | suricata card <name> | suricata mute|unmute <group> <signature> [<address>]
pub const ACTION: &str = "suricata";

/// Could a network card be called that?
pub fn is_card(name: &str) -> bool {
    (1..=15).contains(&name.len())
        && name != "lo"
        && !name.starts_with(['-', '.'])
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::is_card;

    #[test]
    fn cards() {
        assert!(["eth0", "enp5s0", "wlp3s0f0u1", "br-1234", "eth0.5"].iter().all(|name| is_card(name)));
        assert!(!["", "lo", "-x", "a b", "eth0\n", "a/b", "abcdefghijklmnop", "..", "a:b"].iter().any(|name| is_card(name)));
    }
}
