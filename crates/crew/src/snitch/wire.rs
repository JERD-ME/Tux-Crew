// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Protocol Buffers: a message is a row of fields, each with its number and how its value is written.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wire<'a> {
    Number(u64),
    /// A text, or a message in the message.
    Bytes(&'a [u8]),
    /// Eight or four bytes, for numbers that this app doesn't use.
    Other,
}

impl<'a> Wire<'a> {
    pub fn number(self) -> Option<u64> {
        if let Wire::Number(n) = self { Some(n) } else { None }
    }

    pub fn bytes(self) -> Option<&'a [u8]> {
        if let Wire::Bytes(b) = self { Some(b) } else { None }
    }
}

/// Seven bits in each byte, the lowest first. The last one has no eighth bit.
fn number(bytes: &mut &[u8]) -> Option<u64> {
    let mut all = 0u64;
    for at in 0..10 {
        let (first, rest) = bytes.split_first()?;
        *bytes = rest;
        all |= u64::from(first & 0x7f).checked_shl(7 * at)?;
        if first & 0x80 == 0 {
            return Some(all);
        }
    }
    None
}

/// The fields with their numbers. Ends early where the message is damaged.
pub fn fields(mut bytes: &[u8]) -> impl Iterator<Item = (u32, Wire<'_>)> {
    std::iter::from_fn(move || {
        let key = number(&mut bytes)?;
        let mut take = |long: usize| {
            let (part, rest) = bytes.split_at_checked(long)?;
            bytes = rest;
            Some(part)
        };
        let value = match key & 7 {
            0 => Wire::Number(number(&mut bytes)?),
            1 => take(8).map(|_| Wire::Other)?,
            5 => take(4).map(|_| Wire::Other)?,
            2 => {
                let long = usize::try_from(number(&mut bytes)?).ok()?;
                let (part, rest) = bytes.split_at_checked(long)?;
                bytes = rest;
                Wire::Bytes(part)
            }
            _ => return None,
        };
        Some(((key >> 3) as u32, value))
    })
}

/// Programs can call themselves whatever they like, so nothing in it can change how the rest looks.
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

/// A message that is being written.
#[derive(Debug, Default)]
pub struct Message(pub Vec<u8>);

impl Message {
    fn put(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.0.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.0.push(n as u8);
    }

    pub fn number(mut self, field: u32, value: u64) -> Message {
        self.put(u64::from(field) << 3);
        self.put(value);
        self
    }

    pub fn bytes(mut self, field: u32, value: &[u8]) -> Message {
        self.put(u64::from(field) << 3 | 2);
        self.put(value.len() as u64);
        self.0.extend(value);
        self
    }

    pub fn text(self, field: u32, value: &str) -> Message {
        self.bytes(field, value.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let message = Message::default().number(1, 300).text(2, "ü").bytes(17, &[]).number(3, u64::MAX).0;
        assert_eq!(message[..3], [8, 0xac, 2]);
        let all: Vec<_> = fields(&message).collect();
        assert_eq!(all, [(1, Wire::Number(300)), (2, Wire::Bytes("ü".as_bytes())), (17, Wire::Bytes(b"")), (3, Wire::Number(u64::MAX))]);
        // other kinds are skipped, and damage ends it
        assert_eq!(fields(&[0x09, 1, 2, 3, 4, 5, 6, 7, 8, 0x15, 1, 2, 3, 4, 0x18, 5]).last(), Some((3, Wire::Number(5))));
        assert_eq!(fields(&[0x08, 1, 0x12, 9, 1]).count(), 1);
        assert_eq!(fields(&[0xff; 12]).count(), 0);
        assert_eq!(text(b"a\x1b[1m\xff"), "a\u{fffd}[1m\u{fffd}");
    }
}
