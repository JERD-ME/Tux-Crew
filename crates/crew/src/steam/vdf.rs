// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The text files of Steam: names, each with a text or with a table of more names. A change only touches the bytes that it is about, and it is
//! read again before anybody gets it, so a file never comes out worse than it went in.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// Tables in tables. Steam has less than ten.
const DEEP: usize = 64;

/// A name and what belongs to it.
#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    value: Value,
    /// Where all of it stands in the file.
    all: Range<usize>,
}

#[derive(Debug, Clone)]
enum Value {
    /// The text, and where it stands with its quotation marks.
    Text(String, Range<usize>),
    /// What is in the table, and where its last bracket is.
    Table(Vec<Node>, usize),
}

impl Node {
    fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    pub fn text(&self) -> Option<&str> {
        if let Value::Text(text, _) = &self.value { Some(text) } else { None }
    }

    /// What is in it. Nothing for a text.
    pub fn nodes(&self) -> &[Node] {
        if let Value::Table(nodes, _) = &self.value { nodes } else { &[] }
    }

    /// The text of this name in it.
    pub fn word(&self, name: &str) -> Option<&str> {
        self.nodes().iter().find(|node| node.is(name))?.text()
    }
}

/// The table at the end of these names.
pub fn table<'a>(nodes: &'a [Node], way: &[&str]) -> Option<&'a Node> {
    let (first, rest) = way.split_first()?;
    let node = nodes.iter().find(|node| node.is(first) && matches!(node.value, Value::Table(..)))?;
    if rest.is_empty() { Some(node) } else { table(node.nodes(), rest) }
}

enum Token {
    Word(String, Range<usize>),
    Open,
    Close(usize),
    End,
}

struct Reader<'a> {
    file: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    /// None: this isn't such a file, or it has something in it that nobody here knows.
    fn next(&mut self) -> Option<Token> {
        loop {
            let rest = &self.file[self.at..];
            match rest {
                [] => return Some(Token::End),
                [b' ' | b'\t' | b'\r' | b'\n', ..] => self.at += 1,
                [b'/', b'/', ..] => self.at += rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len()),
                [b'{', ..] => {
                    self.at += 1;
                    return Some(Token::Open);
                }
                [b'}', ..] => {
                    self.at += 1;
                    return Some(Token::Close(self.at - 1));
                }
                [b'"', ..] => return self.quoted(),
                [b'[' | b']' | b'#' | 0, ..] => return None,
                _ => {
                    let end = rest.iter().position(|b| b" \t\r\n{}\"".contains(b)).unwrap_or(rest.len());
                    let from = self.at;
                    self.at += end;
                    return Some(Token::Word(String::from_utf8_lossy(&rest[..end]).into_owned(), from..self.at));
                }
            }
        }
    }

    fn quoted(&mut self) -> Option<Token> {
        let from = self.at;
        let (mut word, mut at) = (vec![], from + 1);
        loop {
            match (*self.file.get(at)?, self.file.get(at + 1)) {
                (b'"', _) => break,
                (b'\\', Some(sign)) => {
                    match sign {
                        b'n' => word.push(b'\n'),
                        b't' => word.push(b'\t'),
                        b'\\' | b'"' => word.push(*sign),
                        _ => word.extend([b'\\', *sign]),
                    }
                    at += 2;
                }
                (b, _) => {
                    word.push(b);
                    at += 1;
                }
            }
        }
        self.at = at + 1;
        Some(Token::Word(String::from_utf8_lossy(&word).into_owned(), from..self.at))
    }

    /// Up to the bracket that ends the table, whose place comes back, too, or up to the end of the file.
    fn nodes(&mut self, deep: usize) -> Option<(Vec<Node>, Option<usize>)> {
        let mut found = vec![];
        loop {
            let (name, from) = match self.next()? {
                Token::Word(name, place) => (name, place.start),
                Token::Close(at) if deep > 0 => return Some((found, Some(at))),
                Token::End if deep == 0 => return Some((found, None)),
                _ => return None,
            };
            let value = match self.next()? {
                Token::Word(text, place) => Value::Text(text, place),
                Token::Open if deep < DEEP => {
                    let (nodes, end) = self.nodes(deep + 1)?;
                    Value::Table(nodes, end?)
                }
                _ => return None,
            };
            found.push(Node { name, value, all: from..self.at });
        }
    }
}

/// None: it is damaged, or not such a file.
pub fn read(file: &[u8]) -> Option<Vec<Node>> {
    let start = if file.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
    Some(Reader { file, at: start }.nodes(0)?.0).filter(|nodes| !nodes.is_empty())
}

/// What should become of one line of a table that has a table for each of its lines.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// These names in it get these texts. Everything else in it stays.
    Set(Vec<(&'static str, String)>),
    Gone,
}

fn quote(text: &str) -> String {
    let mut all = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => all.push_str("\\\\"),
            '"' => all.push_str("\\\""),
            '\n' => all.push_str("\\n"),
            '\t' => all.push_str("\\t"),
            c => all.push(c),
        }
    }
    all.push('"');
    all
}

/// Lines the way Steam writes them.
fn table_of(name: &str, deep: usize, inside: &str) -> String {
    let tabs = "\t".repeat(deep);
    format!("{tabs}{}\n{tabs}{{\n{inside}{tabs}}}\n", quote(name))
}

fn line_of(name: &str, text: &str, deep: usize) -> String {
    format!("{}{}\t\t{}\n", "\t".repeat(deep), quote(name), quote(text))
}

/// Where new lines go in front of the bracket that ends a table, and what has to stand before them.
fn before(file: &[u8], bracket: usize) -> (usize, &'static str) {
    let line = file[..bracket].iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
    if file[line..bracket].iter().all(|b| b" \t".contains(b)) && line > 0 { (line, "") } else { (bracket, "\n") }
}

/// All of the line that this stands on, if nothing else does.
fn line_around(file: &[u8], place: &Range<usize>) -> Range<usize> {
    let blank = |b: &u8| b" \t\r".contains(b);
    let start = place.start - file[..place.start].iter().rev().take_while(|b| blank(b)).count();
    let end = place.end + file[place.end..].iter().take_while(|b| blank(b)).count();
    let (alone, last) = (start == 0 || file[start - 1] == b'\n', file.get(end) == Some(&b'\n'));
    if alone && last { start..end + 1 } else { place.clone() }
}

/// Puts the pieces into the file, each in the place of what is there now. Several can go to the same place, one after the other.
fn put(file: &[u8], mut pieces: Vec<(Range<usize>, String)>) -> Option<Vec<u8>> {
    pieces.sort_by_key(|(place, _)| (place.start, place.end));
    let (mut all, mut at) = (Vec::with_capacity(file.len() + 1024), 0);
    for (place, text) in pieces {
        all.extend(file.get(at..place.start)?);
        all.extend(text.as_bytes());
        at = place.end;
    }
    all.extend(file.get(at..)?);
    Some(all)
}

/// Makes the tables on the way that aren't there. The first one has to be: without it, this is another file.
fn with_table(file: &[u8], way: &[&str]) -> Option<Vec<u8>> {
    let nodes = read(file)?;
    let there = (1..=way.len()).take_while(|n| table(&nodes, &way[..*n]).is_some()).last()?;
    if there == way.len() {
        return Some(file.into());
    }
    let parent = table(&nodes, &way[..there])?;
    if parent.nodes().iter().any(|node| node.is(way[there])) {
        return None; // a text where a table should be
    }
    let Value::Table(_, bracket) = parent.value else { return None };
    let mut text = String::new();
    for deep in (there..way.len()).rev() {
        text = table_of(way[deep], deep, &text);
    }
    let (place, first) = before(file, bracket);
    put(file, vec![(place..place, format!("{first}{text}"))])
}

/// The file with these changes to the lines of one table. way: the names that lead to it. None: that can't be done safely, so it stays as it is.
pub fn changed(file: &[u8], way: &[&str], changes: &BTreeMap<String, Change>) -> Option<Vec<u8>> {
    let adds = changes.values().any(|change| matches!(change, Change::Set(_)));
    let nodes = read(file)?;
    if table(&nodes, way).is_none() && !adds {
        return Some(file.into());
    }
    let start = with_table(file, way)?;
    let nodes = read(&start)?;
    let home = table(&nodes, way)?;
    let Value::Table(lines, bracket) = &home.value else { return None };
    let (end, first) = before(&start, *bracket);
    let (mut pieces, mut new) = (vec![], String::new());
    for (name, change) in changes {
        let line = lines.iter().find(|node| node.is(name));
        match (change, line) {
            (Change::Gone, _) => pieces.extend(lines.iter().filter(|node| node.is(name)).map(|node| (line_around(&start, &node.all), String::new()))),
            (Change::Set(texts), None) => {
                let inside: String = texts.iter().map(|(name, text)| line_of(name, text, way.len() + 1)).collect();
                new.push_str(&table_of(name, way.len(), &inside));
            }
            (Change::Set(texts), Some(Node { value: Value::Table(inside, bracket), .. })) => {
                let (end, first) = before(&start, *bracket);
                let mut more = String::new();
                for (name, text) in texts {
                    match inside.iter().find(|node| node.is(name)).map(|node| &node.value) {
                        Some(Value::Text(_, place)) => pieces.push((place.clone(), quote(text))),
                        Some(Value::Table(..)) => return None,
                        None => more.push_str(&line_of(name, text, way.len() + 1)),
                    }
                }
                if !more.is_empty() {
                    pieces.push((end..end, format!("{first}{more}")));
                }
            }
            (Change::Set(_), Some(_)) => return None,
        }
    }
    if !new.is_empty() {
        pieces.push((end..end, format!("{first}{new}")));
    }
    let done = put(&start, pieces)?;
    is_right(file, &done, way, changes).then_some(done)
}

/// A name with those of the tables it is in, and its text. A table has none.
type Row = (Vec<String>, Option<String>);

fn rows(nodes: &[Node], way: &mut Vec<String>, all: &mut Vec<Row>) {
    for node in nodes {
        way.push(node.name.to_ascii_lowercase());
        all.push((way.clone(), node.text().map(String::from)));
        rows(node.nodes(), way, all);
        way.pop();
    }
}

/// Is everything else as it was, and what should change as it should be?
fn is_right(old: &[u8], new: &[u8], way: &[&str], changes: &BTreeMap<String, Change>) -> bool {
    let way: Vec<String> = way.iter().map(|name| name.to_ascii_lowercase()).collect();
    let touched: BTreeSet<Vec<String>> = changes
        .iter()
        .flat_map(|(line, change)| {
            let line: Vec<String> = way.iter().cloned().chain([line.to_ascii_lowercase()]).collect();
            match change {
                Change::Gone => vec![line],
                Change::Set(texts) => texts.iter().map(|(name, _)| line.iter().cloned().chain([name.to_ascii_lowercase()]).collect()).collect(),
            }
        })
        .collect();
    let rest = |file: &[u8]| -> Option<Vec<Row>> {
        let mut all = vec![];
        rows(&read(file)?, &mut vec![], &mut all);
        // tables on the way, and those of the lines, can be new
        all.retain(|(name, text)| {
            let made = text.is_none() && (way.starts_with(name) || name.len() == way.len() + 1 && name.starts_with(&way));
            !made && !(way.len()..=name.len()).any(|n| touched.contains(&name[..n]))
        });
        Some(all)
    };
    let (Some(before), Some(after), Some(nodes)) = (rest(old), rest(new), read(new)) else { return false };
    let names: Vec<&str> = way.iter().map(String::as_str).collect();
    let lines = table(&nodes, &names).map(Node::nodes).unwrap_or_default();
    before == after
        && changes.iter().all(|(name, change)| {
            let line = lines.iter().find(|node| node.is(name));
            match change {
                Change::Gone => line.is_none(),
                Change::Set(texts) => line.is_some_and(|line| texts.iter().all(|(name, text)| line.word(name) == Some(text))),
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAY: [&str; 3] = ["Store", "Steam", "apps"];
    const FILE: &str = "\"Store\"\n{\n\t\"friends\"\n\t{\n\t\t\"1\"\t\t\"Zo\\\"e\\\\\"\n\t}\n\t\"steam\"\n\t{\n\t\t\"apps\"\n\t\t{\n\t\t\t\"10\"\n\t\t\t{\n\t\t\t\t\"LastPlayed\"\t\t\"5\"\n\t\t\t\t\"LaunchOptions\"\t\t\"-novid\"\n\t\t\t}\n\t\t\t\"20\"\n\t\t\t{\n\t\t\t\t\"LastPlayed\"\t\t\"6\"\n\t\t\t}\n\t\t}\n\t}\n}\n";

    fn set(text: &str) -> Change {
        Change::Set(vec![("LaunchOptions", text.into())])
    }

    fn change(file: &str, all: &[(&str, Change)]) -> Option<String> {
        let all = all.iter().map(|(name, change)| (name.to_string(), change.clone())).collect();
        changed(file.as_bytes(), &WAY, &all).map(|file| String::from_utf8(file).unwrap())
    }

    #[test]
    fn what_is_in_a_file() {
        let nodes = read(FILE.as_bytes()).unwrap();
        assert_eq!(table(&nodes, &["store", "friends"]).unwrap().word("1"), Some("Zo\"e\\"));
        let apps = table(&nodes, &WAY).unwrap();
        assert_eq!(
            apps.nodes().iter().map(|node| (&node.name[..], node.word("launchoptions"))).collect::<Vec<_>>(),
            [("10", Some("-novid")), ("20", None)]
        );
        assert!(table(&nodes, &["Store", "Else"]).is_none());
        // with a note and without quotation marks, as people write them
        let own = read(b"\"tools\" // these\n{\n  GE { \"path\" \".\" }\n}").unwrap();
        assert_eq!(table(&own, &["tools", "GE"]).unwrap().word("path"), Some("."));
    }

    #[test]
    fn only_the_right_bytes_change() {
        let new = change(FILE, &[("10", set("MANGOHUD=1 %command% -name \"a\\b\""))]).unwrap();
        assert_eq!(new, FILE.replace("\"-novid\"", "\"MANGOHUD=1 %command% -name \\\"a\\\\b\\\"\""));
        assert_eq!(change(&new, &[("10", set("-novid"))]).unwrap(), FILE);
        // a name that isn't there yet, and a line that isn't
        let new = change(FILE, &[("20", set("-a")), ("30", set("-b"))]).unwrap();
        let more = FILE
            .replace("\"6\"\n", "\"6\"\n\t\t\t\t\"LaunchOptions\"\t\t\"-a\"\n")
            .replace("\t\t\t}\n\t\t}\n", "\t\t\t}\n\t\t\t\"30\"\n\t\t\t{\n\t\t\t\t\"LaunchOptions\"\t\t\"-b\"\n\t\t\t}\n\t\t}\n");
        assert_eq!(new, more);
        assert_eq!(change(&new, &[("30", Change::Gone)]).unwrap(), FILE.replace("\"6\"\n", "\"6\"\n\t\t\t\t\"LaunchOptions\"\t\t\"-a\"\n"));
        assert_eq!(change(FILE, &[("77", Change::Gone)]).unwrap(), FILE);
        assert_eq!(change(FILE, &[]).unwrap(), FILE);
    }

    #[test]
    fn a_table_that_is_not_there() {
        let new = change("\"Store\"\n{\n}\n", &[("5", set("x"))]).unwrap();
        assert_eq!(
            new,
            "\"Store\"\n{\n\t\"Steam\"\n\t{\n\t\t\"apps\"\n\t\t{\n\t\t\t\"5\"\n\t\t\t{\n\t\t\t\t\"LaunchOptions\"\t\t\"x\"\n\t\t\t}\n\t\t}\n\t}\n}\n"
        );
        assert_eq!(change("\"Store\"\n{\n}\n", &[("5", Change::Gone)]).unwrap(), "\"Store\"\n{\n}\n");
        // all in one line
        let new = change("\"Store\" { \"Steam\" { \"apps\" { \"5\" { \"a\" \"b\" } } } }", &[("5", set("x")), ("6", set("y"))]).unwrap();
        let nodes = read(new.as_bytes()).unwrap();
        let apps = table(&nodes, &WAY).unwrap();
        assert_eq!((apps.nodes()[0].word("a"), apps.nodes()[0].word("LaunchOptions")), (Some("b"), Some("x")));
        assert_eq!(apps.nodes()[1].word("LaunchOptions"), Some("y"));
        assert_eq!(change(&new, &[("6", Change::Gone)]).map(|file| read(file.as_bytes()).unwrap().len()), Some(1));
    }

    #[test]
    fn what_is_left_alone() {
        for (file, why) in [
            ("", "empty"),
            ("\"Other\"\n{\n}\n", "another file"),
            ("\"Store\"\n{\n", "cut off"),
            ("\"Store\"\n{\n}\n}\n", "a bracket too many"),
            ("\"Store\"\n{\n\t\"a", "cut off in a name"),
            ("\"Store\"\n{\n\t\"Steam\"\t\t\"text\"\n}\n", "a text on the way"),
            ("\"Store\" { \"Steam\" { \"apps\" { \"10\" \"text\" } } }", "a text instead of a line"),
            ("\"Store\" { \"Steam\" { \"apps\" { \"10\" { \"LaunchOptions\" { } } } } }", "a table instead of a text"),
            ("\"Store\" { \"a\" \"b\" [$WIN32] }", "conditions"),
        ] {
            assert_eq!(change(file, &[("10", set("x"))]), None, "{why}");
        }
        let deep = format!("{}{}", "\"a\"{".repeat(5000), "}".repeat(5000));
        assert!(read(deep.as_bytes()).is_none());
    }

    #[test]
    fn bytes_that_are_no_text_stay() {
        let file = [b"\"Store\"\n{\n\t\"name\"\t\t\"\xff\xfe\"\n\t\"Steam\"\n\t{\n\t}\n}\n".as_slice()].concat();
        let new = changed(&file, &WAY, &[("5".to_string(), set("x"))].into()).unwrap();
        assert!(new.windows(2).any(|two| two == b"\xff\xfe"));
        assert!(new.starts_with(&file[..30]));
    }

    #[test]
    fn every_line_twice() {
        // the first one counts, for Steam too, and none is left when it goes
        let file = "\"Store\" { \"Steam\" { \"apps\" {\n \"5\" { \"LaunchOptions\" \"a\" }\n \"5\" { \"LaunchOptions\" \"b\" }\n} } }";
        assert!(change(file, &[("5", set("x"))]).is_none_or(|new| new.contains("\"x\"") && new.contains("\"b\"")));
        assert!(!change(file, &[("5", Change::Gone)]).unwrap().contains("\"5\""));
    }
}
