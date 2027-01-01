// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Reads the headers of HTTP/2, which are packed (RFC 7541): names and values that were there before are only numbers, and letters that are common
//! take fewer bits.

use std::collections::VecDeque;
use std::sync::LazyLock;

pub type Header = (Vec<u8>, Vec<u8>);

/// What each side knows from the start, from number 1 on.
#[rustfmt::skip]
const FIXED: [(&str, &str); 61] = [
    (":authority", ""), (":method", "GET"), (":method", "POST"), (":path", "/"), (":path", "/index.html"), (":scheme", "http"), (":scheme", "https"),
    (":status", "200"), (":status", "204"), (":status", "206"), (":status", "304"), (":status", "400"), (":status", "404"), (":status", "500"),
    ("accept-charset", ""), ("accept-encoding", "gzip, deflate"), ("accept-language", ""), ("accept-ranges", ""), ("accept", ""),
    ("access-control-allow-origin", ""), ("age", ""), ("allow", ""), ("authorization", ""), ("cache-control", ""), ("content-disposition", ""),
    ("content-encoding", ""), ("content-language", ""), ("content-length", ""), ("content-location", ""), ("content-range", ""), ("content-type", ""),
    ("cookie", ""), ("date", ""), ("etag", ""), ("expect", ""), ("expires", ""), ("from", ""), ("host", ""), ("if-match", ""), ("if-modified-since", ""),
    ("if-none-match", ""), ("if-range", ""), ("if-unmodified-since", ""), ("last-modified", ""), ("link", ""), ("location", ""), ("max-forwards", ""),
    ("proxy-authenticate", ""), ("proxy-authorization", ""), ("range", ""), ("referer", ""), ("refresh", ""), ("retry-after", ""), ("server", ""),
    ("set-cookie", ""), ("strict-transport-security", ""), ("transfer-encoding", ""), ("user-agent", ""), ("vary", ""), ("via", ""),
    ("www-authenticate", ""),
];

/// So many bits stand for each byte. The bits themselves follow from that: they count up from the shortest to the longest.
#[rustfmt::skip]
const BITS: [u8; 256] = [
    13, 23, 28, 28, 28, 28, 28, 28, 28, 24, 30, 28, 28, 30, 28, 28, 28, 28, 28, 28, 28, 28, 30, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    6, 10, 10, 12, 13, 6, 8, 11, 10, 10, 8, 11, 8, 6, 6, 6, 5, 5, 5, 6, 6, 6, 6, 6, 6, 6, 7, 8, 15, 6, 12, 10,
    13, 6, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 8, 7, 8, 13, 19, 13, 14, 6,
    15, 5, 6, 5, 6, 5, 6, 6, 6, 5, 7, 7, 6, 6, 6, 5, 6, 7, 6, 5, 5, 6, 7, 7, 7, 7, 7, 15, 11, 14, 13, 28,
    20, 22, 20, 20, 22, 22, 22, 23, 22, 23, 23, 23, 23, 23, 24, 23, 24, 24, 22, 23, 24, 23, 23, 23, 23, 21, 22, 23, 22, 23, 23, 24,
    22, 21, 20, 22, 22, 23, 23, 21, 23, 22, 22, 24, 21, 22, 23, 23, 21, 21, 22, 21, 23, 22, 23, 23, 20, 22, 22, 22, 23, 22, 22, 23,
    26, 26, 20, 19, 22, 23, 22, 25, 26, 26, 26, 27, 27, 26, 24, 25, 19, 21, 26, 27, 27, 26, 27, 24, 21, 21, 26, 26, 28, 27, 27, 27,
    20, 24, 20, 21, 22, 21, 21, 23, 22, 22, 25, 25, 24, 24, 26, 23, 26, 27, 26, 26, 27, 27, 27, 27, 27, 28, 27, 27, 27, 27, 27, 26,
];
const MOST_BITS: usize = 30;

/// For each number of bits: the first code, and the bytes in the order of their codes.
static CODES: LazyLock<Vec<(u32, Vec<u8>)>> = LazyLock::new(|| {
    let mut code = 0;
    let of = |bits: usize| -> Vec<u8> { (0..=255).filter(|byte| usize::from(BITS[usize::from(*byte)]) == bits).collect() };
    let mut all = vec![];
    for bits in 0..=MOST_BITS {
        code <<= 1;
        let bytes = of(bits);
        let first = code;
        code += bytes.len() as u32;
        all.push((first, bytes));
    }
    all
});

fn unpacked(bytes: &[u8]) -> Option<Vec<u8>> {
    let (mut out, mut code, mut bits) = (vec![], 0u32, 0usize);
    for n in 0..bytes.len() * 8 {
        code = code << 1 | u32::from(bytes[n / 8] >> (7 - n % 8) & 1);
        bits += 1;
        let (first, all) = CODES.get(bits)?;
        if let Some(byte) = code.checked_sub(*first).and_then(|at| all.get(at as usize)) {
            out.push(*byte);
            (code, bits) = (0, 0);
        }
    }
    // the last byte is filled up with ones
    (bits < 8 && code == (1 << bits) - 1).then_some(out)
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    /// A number that begins in the last bits of this byte.
    fn number(&mut self, first: u8, bits: u32) -> Option<usize> {
        let most = (1usize << bits) - 1;
        let mut number = usize::from(first) & most;
        if number < most {
            return Some(number);
        }
        for shift in [0, 7, 14, 21] {
            let byte = self.byte()?;
            number += usize::from(byte & 127) << shift;
            if byte < 128 {
                return Some(number);
            }
        }
        None
    }

    fn text(&mut self) -> Option<Vec<u8>> {
        let first = self.byte()?;
        let long = self.number(first, 7)?;
        let (text, rest) = self.0.split_at_checked(long)?;
        self.0 = rest;
        if first & 128 == 0 { Some(text.into()) } else { unpacked(text) }
    }
}

/// What the other side has said before on this connection.
pub struct Table {
    /// The newest first.
    own: VecDeque<Header>,
    most: usize,
}

/// Neither side has asked for another size.
const USUAL: usize = 4096;

impl Default for Table {
    fn default() -> Table {
        Table { own: VecDeque::new(), most: USUAL }
    }
}

impl Table {
    fn at(&self, number: usize) -> Option<Header> {
        let at = number.checked_sub(1)?;
        match FIXED.get(at) {
            Some((name, value)) => Some((name.as_bytes().into(), value.as_bytes().into())),
            None => self.own.get(at - FIXED.len()).cloned(),
        }
    }

    fn cut(&mut self) {
        let size = |own: &VecDeque<Header>| own.iter().map(|(name, value)| name.len() + value.len() + 32).sum::<usize>();
        while size(&self.own) > self.most {
            self.own.pop_back();
        }
    }

    /// None: that isn't right, and nothing that comes later can be read.
    pub fn read(&mut self, block: &[u8]) -> Option<Vec<Header>> {
        let (mut reader, mut all) = (Reader(block), vec![]);
        while let Some(first) = reader.byte() {
            if first & 128 != 0 {
                let number = reader.number(first, 7)?;
                all.push(self.at(number)?);
            } else if first & 0b1110_0000 == 0b0010_0000 {
                self.most = reader.number(first, 5).filter(|most| *most <= USUAL)?;
                self.cut();
            } else {
                let keeps = first & 64 != 0;
                let number = reader.number(first, if keeps { 6 } else { 4 })?;
                let name = if number == 0 { reader.text()? } else { self.at(number)?.0 };
                let header = (name, reader.text()?);
                if keeps {
                    self.own.push_front(header.clone());
                    self.cut();
                }
                all.push(header);
            }
        }
        Some(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(table: &mut Table, hex: &str) -> Option<String> {
        let digits: Vec<char> = hex.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes: Vec<u8> = digits.chunks(2).map(|two| u8::from_str_radix(&two.iter().collect::<String>(), 16).unwrap()).collect();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        Some(table.read(&bytes)?.iter().map(|(name, value)| format!("{}={}", text(name), text(value))).collect::<Vec<_>>().join(" "))
    }

    /// The examples of the standard.
    #[test]
    fn what_the_standard_says() {
        let mut table = Table::default();
        let begin = ":method=GET :scheme=http :path=/ :authority=www.example.com";
        assert_eq!(read(&mut table, "8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff").as_deref(), Some(begin));
        assert_eq!(read(&mut table, "8286 84be 5886 a8eb 1064 9cbf"), Some(format!("{begin} cache-control=no-cache")));
        let last = ":method=GET :scheme=https :path=/index.html :authority=www.example.com custom-key=custom-value";
        assert_eq!(read(&mut table, "8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf").as_deref(), Some(last));
        // the same without packed letters
        assert_eq!(read(&mut Table::default(), "8286 8441 0f77 7777 2e65 7861 6d70 6c65 2e63 6f6d").as_deref(), Some(begin));
    }

    #[test]
    fn old_ones_go() {
        // with room for 256 bytes, as in the answers of the standard
        let mut table = Table::default();
        let one = "3fe101 4803 3330 3258 0770 7269 7661 7465 611d 4d6f 6e2c 2032 3120 4f63 7420 3230 3133 2032 303a 3133 3a32 3120 474d 546e 1768 7474 7073 3a2f 2f77 7777 2e65 7861 6d70 6c65 2e63 6f6d";
        let end = "cache-control=private date=Mon, 21 Oct 2013 20:13:21 GMT location=https://www.example.com";
        assert_eq!(read(&mut table, one), Some(format!(":status=302 {end}")));
        assert_eq!((table.own.len(), table.most), (4, 256));
        assert_eq!(read(&mut table, "4803 3330 37c1 c0bf"), Some(format!(":status=307 {end}")));
        assert_eq!((table.own.len(), table.own[0].1.as_slice()), (4, &b"307"[..]));
    }

    #[test]
    fn nonsense() {
        for wrong in ["80", "ff", "ffffffffffff", "be", "41 8c f1", "41 81 00", "3fe13f", "00", "0085 ffffffffff"] {
            assert_eq!(read(&mut Table::default(), wrong), None, "{wrong}");
        }
    }
}
