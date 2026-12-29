// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Programs that the user added to Steam by hand. They are in a file of their own that isn't text: fields with their kind, name and value.

use std::collections::BTreeMap;
use std::ops::Range;

const OPTIONS: &str = "LaunchOptions";
const DEEP: usize = 8;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shortcut {
    pub number: u32,
    pub name: String,
    pub icon: String,
    pub options: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    /// The text, and where it stands without the 0 at its end.
    Text(Vec<u8>, Range<usize>),
    Number(u32),
    /// What is in it, and where the byte is that ends it.
    Table(Vec<(Vec<u8>, Value)>, usize),
}

struct Bytes<'a> {
    file: &'a [u8],
    at: usize,
}

impl Bytes<'_> {
    fn word(&mut self) -> Option<Range<usize>> {
        let end = self.at + self.file.get(self.at..)?.iter().position(|b| *b == 0)?;
        let word = self.at..end;
        self.at = end + 1;
        Some(word)
    }

    fn table(&mut self, deep: usize) -> Option<Value> {
        let mut all = vec![];
        loop {
            let kind = *self.file.get(self.at)?;
            self.at += 1;
            if kind == 8 {
                return Some(Value::Table(all, self.at - 1));
            }
            let name = self.word()?;
            let value = match kind {
                0 if deep < DEEP => self.table(deep + 1)?,
                1 => self.word().map(|word| Value::Text(self.file[word.clone()].into(), word))?,
                2 => {
                    let four = self.file.get(self.at..self.at + 4)?;
                    self.at += 4;
                    Value::Number(u32::from_le_bytes(four.try_into().ok()?))
                }
                _ => return None, // something new, whose length isn't known
            };
            all.push((self.file[name].into(), value));
        }
    }
}

fn is(name: &[u8], wanted: &str) -> bool {
    name.eq_ignore_ascii_case(wanted.as_bytes())
}

/// The fields of each of them, and where each ends.
fn all_of(file: &[u8]) -> Option<Vec<(Vec<(Vec<u8>, Value)>, usize)>> {
    let mut bytes = Bytes { file, at: 0 };
    let Value::Table(whole, _) = bytes.table(0)? else { return None };
    let (_, list) = whole.into_iter().find(|(name, _)| is(name, "shortcuts"))?;
    let Value::Table(list, _) = list else { return None };
    let each = |(_, one)| if let Value::Table(fields, end) = one { Some((fields, end)) } else { None };
    list.into_iter().map(each).collect()
}

fn number(fields: &[(Vec<u8>, Value)]) -> Option<u32> {
    fields.iter().find_map(|(name, value)| match value {
        Value::Number(number) if is(name, "appid") => Some(*number),
        _ => None,
    })
}

fn text<'a>(fields: &'a [(Vec<u8>, Value)], wanted: &str) -> Option<(&'a [u8], Range<usize>)> {
    fields.iter().find_map(|(name, value)| match value {
        Value::Text(text, place) if is(name, wanted) => Some((&text[..], place.clone())),
        _ => None,
    })
}

/// The same fields with the same values, wherever they stand and whatever the launch options are.
fn alike(one: &[(Vec<u8>, Value)], other: &[(Vec<u8>, Value)]) -> bool {
    let rest = |all: &[(Vec<u8>, Value)]| all.iter().filter(|(name, _)| !is(name, OPTIONS)).cloned().collect::<Vec<_>>();
    let (one, other) = (rest(one), rest(other));
    let equal = |value: &Value, more: &Value| match (value, more) {
        (Value::Text(a, _), Value::Text(b, _)) => a == b,
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::Table(a, _), Value::Table(b, _)) => alike(a, b),
        _ => false,
    };
    one.len() == other.len() && one.iter().zip(&other).all(|((name, value), (second, more))| name == second && equal(value, more))
}

/// The numbers of all of them. None: it can't be read, or one has no number, and then nobody can say which folders are its own.
pub fn numbers(file: &[u8]) -> Option<Vec<u32>> {
    all_of(file)?.iter().map(|(fields, _)| number(fields).filter(|number| *number != 0)).collect()
}

/// None: it is damaged, or of a kind that nobody here knows.
pub fn read(file: &[u8]) -> Option<Vec<Shortcut>> {
    let of = |(fields, _): (Vec<(Vec<u8>, Value)>, usize)| {
        let word = |name| text(&fields, name).map(|(text, _)| String::from_utf8_lossy(text).into_owned()).unwrap_or_default();
        let (name, icon) = (word("appname"), word("icon").trim_matches('"').to_string());
        // the number 0 stands for all games in another file
        Some(Shortcut { number: number(&fields)?, name, icon, options: word(OPTIONS) }).filter(|one| !one.name.is_empty() && one.number != 0)
    };
    Some(all_of(file)?.into_iter().filter_map(of).collect())
}

/// The file with other launch options for these numbers. None: that can't be done safely.
pub fn changed(file: &[u8], options: &BTreeMap<u32, String>) -> Option<Vec<u8>> {
    let all = all_of(file)?;
    let mut pieces: Vec<(Range<usize>, Vec<u8>)> = vec![];
    for (wanted, new) in options {
        // the same program can be there twice, and Steam takes the number for the same one
        let mut same = all.iter().filter(|(fields, _)| number(fields) == Some(*wanted)).peekable();
        same.peek()?;
        if new.contains('\0') {
            return None;
        }
        pieces.extend(same.map(|(fields, end)| match text(fields, OPTIONS) {
            Some((_, place)) => (place, new.as_bytes().into()),
            None => (*end..*end, format!("\x01{OPTIONS}\0{new}\0").into()),
        }));
    }
    pieces.sort_by_key(|(place, _)| place.start);
    let (mut done, mut at) = (vec![], 0);
    for (place, new) in pieces {
        done.extend(file.get(at..place.start)?);
        done.extend(new);
        at = place.end;
    }
    done.extend(file.get(at..)?);
    // read again: everything has to be as it was, but for these options
    let mut expected = read(file)?;
    for one in &mut expected {
        if let Some(new) = options.get(&one.number) {
            one.options.clone_from(new);
        }
    }
    let after = all_of(&done)?;
    let same = after.len() == all.len() && after.iter().zip(&all).all(|((new, _), (old, _))| alike(new, old));
    (same && read(&done)? == expected).then_some(done)
}

#[cfg(test)]
mod tests {
    use super::super::samples::shortcuts as made;
    use super::*;

    #[test]
    fn other_options() {
        let file = made(&[(3_000_000_001, "Emulator", "\"/opt/a b.png\"", Some("")), (5, "Other", "", None), (6, "Third", "", Some("-x"))]);
        let read_all = read(&file).unwrap();
        assert_eq!(read_all[0], Shortcut { number: 3_000_000_001, name: "Emulator".into(), icon: "/opt/a b.png".into(), options: String::new() });
        let new = changed(&file, &[(3_000_000_001, "A=1 %command%".to_string()), (5, "-y".into())].into()).unwrap();
        // the byte for byte the same file, but for the two places
        let mut expected =
            made(&[(3_000_000_001, "Emulator", "\"/opt/a b.png\"", Some("A=1 %command%")), (5, "Other", "", None), (6, "Third", "", Some("-x"))]);
        let end = expected.windows(8).rposition(|part| part == b"\x00tags\x00\x010").unwrap();
        let end = expected[..end].windows(8).rposition(|part| part == b"\x00tags\x00\x010").unwrap() + 15;
        expected.splice(end..end, *b"\x01LaunchOptions\x00-y\x00");
        assert_eq!(String::from_utf8_lossy(&new), String::from_utf8_lossy(&expected));
        let options: Vec<String> = read(&new).unwrap().into_iter().map(|one| one.options).collect();
        assert_eq!(options, ["A=1 %command%", "-y", "-x"]);
        // and back
        let back = changed(&new, &[(3_000_000_001, String::new())].into()).unwrap();
        assert_eq!(read(&back).unwrap()[0].options, "");
    }

    #[test]
    fn the_same_program_twice_and_one_without_a_number() {
        let file = made(&[(5, "Twin", "", Some("-x")), (6, "Other", "", Some("-o")), (5, "Twin", "", None), (0, "None", "", Some("-n"))]);
        assert_eq!(read(&file).unwrap().iter().map(|one| one.number).collect::<Vec<_>>(), [5, 6, 5]);
        assert_eq!((numbers(&file), numbers(b"x")), (None, None));
        assert_eq!(numbers(&made(&[(5, "Twin", "", None), (6, "Other", "", None)])), Some(vec![5, 6]));
        assert_eq!(numbers(b"\x00shortcuts\x00\x000\x00\x01AppName\x00Old\x00\x08\x08\x08"), None);
        let new = read(&changed(&file, &[(5, "-y".to_string())].into()).unwrap()).unwrap();
        assert_eq!(new.iter().map(|one| &one.options[..]).collect::<Vec<_>>(), ["-y", "-o", "-y"]);
    }

    #[test]
    fn what_is_left_alone() {
        let file = made(&[(5, "Other", "", Some("-x"))]);
        assert_eq!(changed(&file, &BTreeMap::new()).unwrap(), file);
        assert_eq!(changed(&file, &[(9, "x".to_string())].into()), None); // it isn't there
        assert_eq!(changed(&file, &[(5, "a\0b".to_string())].into()), None);
        for end in 0..file.len() {
            assert_eq!(changed(&file[..end], &[(5, "y".to_string())].into()), None, "{end}");
        }
        assert_eq!(read(b"\x00shortcuts\x00\x07what\x00\x08\x08"), None);
        assert_eq!(read(b"\x00shortcuts\x00\x08\x08"), Some(vec![]));
    }
}
