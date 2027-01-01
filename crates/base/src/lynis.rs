// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Lynis, which looks through the settings of the system for what could be safer. What the app and its admin helper both know about it.

/// The report of the last audit, and which tests are left out.
pub const LOOK: &str = "look-lynis";
pub const RUN: &str = "lynis-run";
/// lynis-details <test>: what Lynis wrote down while it did that test.
pub const DETAILS: &str = "lynis-details";
/// lynis-skip <test> <on or off>
pub const SKIP: &str = "lynis-skip";

/// The name of a test, such as SSH-7408, or one part of a test that looks at several things: SSH-7408:loglevel.
pub fn is_test(name: &str) -> bool {
    let (test, part) = name.split_once(':').map_or((name, None), |(test, part)| (test, Some(part)));
    let is_part = |part: &str| (1..=64).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    test.split_once('-').is_some_and(|(area, number)| {
        (2..=8).contains(&area.len())
            && area.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && (3..=5).contains(&number.len())
            && number.bytes().all(|b| b.is_ascii_digit())
    }) && part.is_none_or(is_part)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_tests() {
        assert!(["SSH-7408", "SSH-7408:loglevel", "PKGS-7420", "HTTP-6643", "CUST-0010"].iter().all(|name| is_test(name)));
        assert!(
            !["", "SSH", "ssh-7408", "SSH-", "SSH-7408:", "SSH-7408 x", "SSH-7408\nx", "--x-1234", "SSH-7408:a b"].iter().any(|name| is_test(name))
        );
    }
}
