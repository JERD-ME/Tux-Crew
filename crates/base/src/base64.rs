// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Bytes as letters, for names of files on a line of text.

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let n = (0..3).fold(0u32, |n, at| n << 8 | u32::from(three.get(at).copied().unwrap_or(0)));
        out.extend((0..4).map(|at| if at > three.len() { '=' } else { LETTERS[(n >> (18 - 6 * at) & 63) as usize] as char }));
    }
    out
}

/// None: that isn't base64. Only the usual form with its = at the end counts.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let letters = text.strip_suffix("==").or_else(|| text.strip_suffix('=')).unwrap_or(text);
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0u32, 0);
    for letter in letters.bytes() {
        bits = bits << 6 | LETTERS.iter().position(|l| *l == letter)? as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways() {
        for (text, bytes) in [("", &b""[..]), ("Zg==", b"f"), ("Zm8=", b"fo"), ("Zm9v", b"foo"), ("ZmH/AGI+", b"fa\xff\0b>")] {
            assert_eq!((decode(text).as_deref(), encode(bytes)), (Some(bytes), text.into()));
        }
        for bad in ["Z", "Zg", "Zg=", "Zm9v=", "Zm9v====", "=", "Zg==Zg==", "Zm 9", "?", "Zm9-", "Zm9v\n"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }
}
