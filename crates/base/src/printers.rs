// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app and the admin helper have to agree on about printers.

/// What the admin helper is asked, and after it "restart", "cancel NUMBER…" or "start NAME".
pub const ACTION: &str = "printing";
/// What prints, as systemd knows it.
pub const SERVICE: &str = "cups.service";

/// The name of a printer, as CUPS allows it, and nothing that a tool could take for an option.
pub fn is_name(name: &str) -> bool {
    (1..=127).contains(&name.len()) && !name.starts_with('-') && !name.chars().any(|c| c.is_whitespace() || c.is_control() || "/#\\'\"?".contains(c))
}

/// The number of something that waits to be printed.
pub fn is_number(text: &str) -> bool {
    (1..=9).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()) && !text.starts_with('0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_numbers() {
        assert!(["office", "HP_LaserJet-200", "Büro", "a+b@192.0.2.7"].iter().all(|name| is_name(name)));
        let long = "x".repeat(128);
        assert!(["", "-a", "a b", "a/b", "a#b", "a\nb", "a\tb", "a'b", &long].iter().all(|name| !is_name(name)));
        assert!(is_number("12") && ["", "012", "-1", "1a", "1234567890"].iter().all(|text| !is_number(text)));
    }
}
