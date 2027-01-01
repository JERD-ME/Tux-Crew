// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The second copy of a table of partitions of the kind GPT, which every drive has at its end. When the start of a drive was written over, it still
//! knows all partitions, with their names and numbers.

const SIGN: &[u8] = b"EFI PART";
/// How a table looks in which nothing was changed.
const USUAL: usize = 128;

#[derive(Debug, PartialEq)]
pub struct Part {
    /// The number behind its name, such as the 3 of sdb3. It isn't always its place in the list: others can have been deleted.
    number: usize,
    /// In bytes.
    pub start: u64,
    pub size: u64,
    kind: String,
    id: String,
    name: String,
    marks: u64,
}

#[derive(Debug, PartialEq)]
pub struct Copy {
    id: String,
    /// The first sector that a partition may have.
    first: u64,
    /// For how many partitions it has room.
    room: usize,
    pub parts: Vec<Part>,
    sector: u64,
}

fn number(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    Some(bytes.get(at..at + len)?.iter().rev().fold(0, |n, byte| n << 8 | u64::from(*byte)))
}

fn sum(bytes: &[u8]) -> u32 {
    let one = |crc: u32, byte: &u8| (0..8).fold(crc ^ u32::from(*byte), |crc, _| if crc & 1 == 1 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 });
    !bytes.iter().fold(u32::MAX, one)
}

fn id(bytes: &[u8]) -> String {
    let hex = |order: &[usize]| order.iter().map(|at| format!("{:02X}", bytes[*at])).collect::<String>();
    [hex(&[3, 2, 1, 0]), hex(&[5, 4]), hex(&[7, 6]), hex(&[8, 9]), hex(&[10, 11, 12, 13, 14, 15])].join("-")
}

fn part(place: usize, bytes: &[u8], sector: u64) -> Option<Part> {
    let (start, last) = (number(bytes, 32, 8)?, number(bytes, 40, 8)?);
    let letters: Vec<u16> = bytes[56..128].chunks(2).map(|two| u16::from_le_bytes([two[0], two[1]])).take_while(|letter| *letter != 0).collect();
    Some(Part {
        number: place + 1,
        start: start.checked_mul(sector)?,
        size: last.checked_sub(start)?.checked_add(1)?.checked_mul(sector)?,
        kind: id(&bytes[..16]),
        id: id(&bytes[16..32]),
        name: String::from_utf16_lossy(&letters),
        marks: number(bytes, 48, 8)?,
    })
}

/// end: the last megabyte of a drive with this size. None: there is no copy, or something in it is damaged.
pub fn copy(end: &[u8], size: u64, sector: u64) -> Option<Copy> {
    let head = end.get(end.len().checked_sub(sector as usize)?..)?;
    let long = number(head, 12, 4)? as usize;
    if !head.starts_with(SIGN) || !(92..=head.len()).contains(&long) {
        return None;
    }
    let mut plain = head[..long].to_vec();
    plain[16..20].fill(0); // the sum itself doesn't count
    let (own, other) = (number(head, 24, 8)?, number(head, 32, 8)?);
    if u64::from(sum(&plain)) != number(head, 16, 4)? || own != (size / sector).checked_sub(1)? || other != 1 {
        return None;
    }
    let (at, room, each) = (number(head, 72, 8)?, number(head, 80, 4)? as usize, number(head, 84, 4)? as usize);
    let begin = usize::try_from(at.checked_mul(sector)?.checked_sub(size.checked_sub(end.len() as u64)?)?).ok()?;
    let list = end.get(begin..begin.checked_add(room.checked_mul(each)?)?)?;
    if each < 128 || u64::from(sum(list)) != number(head, 88, 4)? {
        return None;
    }
    let parts: Option<Vec<Part>> =
        list.chunks(each).enumerate().filter(|(_, one)| one[..16] != [0; 16]).map(|(n, one)| part(n, one, sector)).collect();
    Some(Copy { id: id(&head[56..72]), first: number(head, 40, 8)?, room, parts: parts?, sector })
}

impl Copy {
    /// The input with which sfdisk writes the same table again, at both ends of the drive.
    pub fn script(&self) -> String {
        let mut text = format!("label: gpt\nlabel-id: {}\nfirst-lba: {}\n", self.id, self.first);
        if self.room != USUAL {
            text += &format!("table-length: {}\n", self.room);
        }
        for part in &self.parts {
            let (start, size) = (part.start / self.sector, part.size / self.sector);
            text += &format!("{} : start={start}, size={size}, type={}, uuid={}", part.number, part.kind, part.id);
            if !part.name.is_empty() {
                let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b" _-.()".contains(byte);
                let name = part.name.bytes().map(|byte| if plain(&byte) { char::from(byte).to_string() } else { format!("\\x{byte:02x}") });
                text += &format!(", name=\"{}\"", name.collect::<String>());
            }
            let mut marks: Vec<String> = ["RequiredPartition", "NoBlockIOProtocol", "LegacyBIOSBootable"]
                .iter()
                .enumerate()
                .filter(|(bit, _)| part.marks >> bit & 1 == 1)
                .map(|(_, name)| name.to_string())
                .collect();
            let own: Vec<String> = (48..64).filter(|bit| part.marks >> bit & 1 == 1).map(|bit| bit.to_string()).collect();
            if !own.is_empty() {
                marks.push(format!("GUID:{}", own.join(",")));
            }
            if !marks.is_empty() {
                text += &format!(", attrs=\"{}\"", marks.join(" "));
            }
            text.push('\n');
        }
        text
    }
}

/// The last megabyte of a made-up drive with this size and these partitions, each with its start and size in bytes. One without a size was deleted.
#[cfg(test)]
pub fn made_up(size: u64, parts: &[(u64, u64)]) -> Vec<u8> {
    let mut end = vec![0; 1 << 20];
    let len = end.len();
    let mut list = vec![0; 128 * 128];
    for (n, (start, long)) in parts.iter().enumerate().filter(|(_, (_, long))| *long > 0) {
        let one = &mut list[n * 128..][..128];
        one[..16].copy_from_slice(&[0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4]);
        one[16..32].fill(n as u8 + 1);
        one[32..40].copy_from_slice(&(start / 512).to_le_bytes());
        one[40..48].copy_from_slice(&((start + long) / 512 - 1).to_le_bytes());
        one[48..56].copy_from_slice(&if n == 0 { 1 | 1 << 60 | 1 << 63 } else { 0_u64 }.to_le_bytes());
        for (at, letter) in "Größe \"1\"".encode_utf16().enumerate().filter(|_| n == 0) {
            one[56 + 2 * at..][..2].copy_from_slice(&letter.to_le_bytes());
        }
    }
    let mut head = vec![0; 92];
    head[..8].copy_from_slice(SIGN);
    for (at, value) in
        [(8, 1_u64 << 16), (12, 92), (24, size / 512 - 1), (32, 1), (40, 2048), (48, size / 512 - 34), (72, size / 512 - 33), (80, 128)]
    {
        let long = if [8, 12, 80].contains(&at) { 4 } else { 8 };
        head[at..at + long].copy_from_slice(&value.to_le_bytes()[..long]);
    }
    head[56..72].fill(0xab);
    head[84..88].copy_from_slice(&128_u32.to_le_bytes());
    head[88..92].copy_from_slice(&sum(&list).to_le_bytes());
    let whole = sum(&head);
    head[16..20].copy_from_slice(&whole.to_le_bytes());
    end[len - 33 * 512..][..list.len()].copy_from_slice(&list);
    end[len - 512..][..92].copy_from_slice(&head);
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn what_the_second_copy_says() {
        assert_eq!(sum(b"123456789"), 0xcbf4_3926);
        let end = made_up(300 * MB, &[(MB, 100 * MB), (101 * MB, 50 * MB)]);
        let copy = copy(&end, 300 * MB, 512).unwrap();
        assert_eq!(copy.parts.iter().map(|part| (part.start, part.size)).collect::<Vec<_>>(), [(MB, 100 * MB), (101 * MB, 50 * MB)]);
        assert_eq!(
            copy.script(),
            "label: gpt\nlabel-id: ABABABAB-ABAB-ABAB-ABAB-ABABABABABAB\nfirst-lba: 2048\n\
             1 : start=2048, size=204800, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, uuid=01010101-0101-0101-0101-010101010101, \
             name=\"Gr\\xc3\\xb6\\xc3\\x9fe \\x221\\x22\", attrs=\"RequiredPartition GUID:60,63\"\n\
             2 : start=206848, size=102400, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, uuid=02020202-0202-0202-0202-020202020202\n"
        );
    }

    /// What goes by the numbers would point to another partition.
    #[test]
    fn a_deleted_one_leaves_a_gap() {
        let end = made_up(300 * MB, &[(MB, 100 * MB), (0, 0), (151 * MB, 50 * MB)]);
        let script = copy(&end, 300 * MB, 512).unwrap().script();
        let starts: Vec<&str> = script.lines().skip(3).map(|line| line.split(',').next().unwrap()).collect();
        assert_eq!(starts, ["1 : start=2048", "3 : start=309248"]);
    }

    #[test]
    fn a_damaged_copy_is_none() {
        let good = made_up(300 * MB, &[(MB, 100 * MB)]);
        assert_eq!(copy(&good, 301 * MB, 512), None, "it belongs to a smaller drive");
        assert_eq!(copy(&good, 300 * MB, 4096), None);
        assert_eq!(copy(&[], 300 * MB, 512), None);
        assert_eq!(copy(&vec![0; 1 << 20], 300 * MB, 512), None);
        for at in [good.len() - 512, good.len() - 480, good.len() - 512 + 72, good.len() - 33 * 512 + 3] {
            let mut bad = good.clone();
            bad[at] ^= 1;
            assert_eq!(copy(&bad, 300 * MB, 512), None, "{at}");
        }
    }
}
