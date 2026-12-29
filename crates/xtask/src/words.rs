// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Brings the files in crates/crew/languages up to date with the texts in the code, and shows how far each one is.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use crew::words;

use crate::{Result, root};

/// Texts of the kernel and of programs that the app only passes on. It has translations for them.
const FROM_OUTSIDE: [&str; 11] =
    ["Charging", "Discharging", "Not charging", "Full", "Low", "Normal", "High", "Critical", "Updated", "Installed", "Removed"];
/// Not words of a language: names of standards, products and the like.
const NAMES: [&str; 16] = [
    "Mesa",
    "Wayland",
    "Vulkan",
    "BIOS",
    "MemAvailable",
    "MemTotal",
    "SwapFree",
    "SwapTotal",
    "Buffers",
    "Cached",
    "Maximum Capacity",
    "Bluetooth",
    "MHz",
    "AuthenticAMD",
    "GenuineIntel",
    "OpenGL",
];

/// A piece of Rust code, as far as it matters here.
#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Word(String),
    Text(String),
    Sign(char),
}

/// The pieces of the code up to its tests, without remarks, each with the number of its line.
fn pieces(code: &str) -> Vec<(usize, Piece)> {
    let code = code.split_once("\n#[cfg(test)]\nmod tests {").map_or(code, |(before, _)| before);
    let letters: Vec<char> = code.chars().collect();
    let (mut out, mut at, mut line) = (vec![], 0, 1);
    let is = |at: usize, c: char| letters.get(at) == Some(&c);
    while at < letters.len() {
        let start = at;
        let c = letters[at];
        let hashes = letters[at..].iter().skip(1).take_while(|c| **c == '#').count();
        if c == '/' && is(at + 1, '/') {
            at += letters[at..].iter().take_while(|c| **c != '\n').count();
        } else if c == 'r' && is(at + 1 + hashes, '"') {
            let end: String = std::iter::once('"').chain(std::iter::repeat_n('#', hashes)).collect();
            let rest: String = letters[at + hashes + 2..].iter().collect();
            let text = rest.split_once(&end).map_or("", |(text, _)| text);
            out.push((line, Piece::Text(text.into())));
            at += hashes + 2 + text.chars().count() + end.len();
        } else if c == '"' {
            let mut text = String::new();
            at += 1;
            while at < letters.len() && letters[at] != '"' {
                if letters[at] != '\\' {
                    text.push(letters[at]);
                    at += 1;
                    continue;
                }
                at += 2;
                match letters.get(at - 1) {
                    Some('n') => text.push('\n'),
                    Some('t') => text.push('\t'),
                    Some('u') => {
                        let number: String = letters[at..].iter().skip(1).take_while(|c| **c != '}').collect();
                        text.extend(u32::from_str_radix(&number, 16).ok().and_then(char::from_u32));
                        at += number.len() + 2;
                    }
                    // the text goes on in the next line
                    Some('\n') => at += letters[at..].iter().take_while(|c| c.is_whitespace()).count(),
                    Some(c) => text.push(*c),
                    None => {}
                }
            }
            at += 1;
            out.push((line, Piece::Text(text)));
        } else if c == '\'' && is(at + 1, '\\') {
            at += 3 + letters[at + 3..].iter().take_while(|c| **c != '\'').count() + 1;
        } else if c == '\'' && is(at + 2, '\'') {
            at += 3;
        } else if c.is_alphanumeric() || c == '_' {
            at += letters[at..].iter().take_while(|c| c.is_alphanumeric() || **c == '_').count();
            out.push((line, Piece::Word(letters[start..at].iter().collect())));
        } else {
            at += 1;
            if !c.is_whitespace() {
                out.push((line, Piece::Sign(c)));
            }
        }
        line += letters[start..at.min(letters.len())].iter().filter(|c| **c == '\n').count();
    }
    out
}

/// A text for the translators.
#[derive(Debug, Clone, PartialEq)]
struct Text {
    english: String,
    /// The form for more than one.
    several: Option<String>,
    place: String,
}

/// The texts in the code of one file, and what is wrong with them.
fn collect(file: &str, code: &str) -> (Vec<Text>, Vec<String>) {
    use Piece::{Sign, Text as Letters, Word};
    let pieces = pieces(code);
    let (mut out, mut wrong) = (vec![], vec![]);
    let mut add = |english: &str, several: Option<&String>| {
        out.push(Text { english: english.into(), several: several.cloned(), place: file.rsplit('/').next().unwrap_or(file).into() })
    };
    // System info keeps its report in English, and looks for the words when it shows them
    let rows = if file.contains("/hwinfo") || file.ends_with("/nutshell.rs") { rows(&pieces) } else { BTreeSet::new() };
    for (at, (line, piece)) in pieces.iter().enumerate() {
        let next = |n: usize| pieces.get(at + n).map(|(_, piece)| piece);
        match piece {
            Word(name) if matches!(name.as_str(), "tr" | "trn" | "word") && next(1) == Some(&Sign('!')) && next(2) == Some(&Sign('(')) => {
                let Some(Letters(english)) = next(3) else {
                    if next(3) != Some(&Sign('$')) {
                        wrong.push(format!("{file}:{line}: not a text, so nobody can translate it"));
                    }
                    continue;
                };
                let several = match (name.as_str(), next(5)) {
                    ("trn", Some(Letters(several))) => Some(several),
                    _ => None,
                };
                add(english, several);
                let given = given(&pieces[at + 3..]);
                let known = |name: &String| given.contains(name) || name == "n" && several.is_some();
                if name != "word" && !given.is_empty() | several.is_some() {
                    let unknown = names(english).into_iter().chain(several.map(|s| names(s)).unwrap_or_default()).find(|name| !known(name));
                    wrong.extend(unknown.map(|name| format!("{file}:{line}: {{{name}}} has no value")));
                }
            }
            // the names of the pages, and of the groups of them
            Letters(text) if file.ends_with("pages/mod.rs") || file.ends_with("/menu.rs") => {
                let loud = |c: char| c.is_ascii_uppercase() || matches!(c, ' ' | '-' | '&');
                // one that is written in its own way is in the texts of `words` already
                if text.len() > 2 && text.chars().all(loud) && words::page_name(text) == words::capital(text) {
                    add(&words::capital(text), None);
                }
            }
            Letters(text) if rows.contains(&at) => {
                let mut start = text.chars();
                let begins = start.next().is_some_and(|c| c.is_ascii_uppercase()) && start.next().is_some_and(|c| c.is_ascii_alphabetic());
                let odd = text.contains(['\\', '{', '}', '=', '/', '_', '\n'])
                    || text.ends_with([' ', '(', '-'])
                    || !text.contains(|c: char| c.is_lowercase());
                if begins && !odd && !NAMES.contains(&text.as_str()) {
                    add(text, None);
                }
            }
            _ => {}
        }
    }
    (out, wrong)
}

/// Where the texts of the calls stand that add a line to System info.
fn rows(pieces: &[(usize, Piece)]) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for (at, (_, piece)) in pieces.iter().enumerate() {
        let adds = matches!(piece, Piece::Word(name) if ["add", "add_always", "add_private", "section", "Section", "Page", "Sensor"].contains(&name.as_str()));
        let begin = pieces[at..].iter().take(5).position(|(_, piece)| *piece == Piece::Sign('('));
        let Some(begin) = begin.filter(|_| adds) else { continue };
        let mut depth = 0;
        for (n, (_, piece)) in pieces.iter().enumerate().skip(at + begin) {
            match piece {
                Piece::Sign('(') => depth += 1,
                Piece::Sign(')') if depth == 1 => break,
                Piece::Sign(')') => depth -= 1,
                Piece::Text(_) => _ = out.insert(n),
                _ => {}
            }
        }
    }
    out
}

/// The names of the values that a call gives: `tr!("…", name, other = 1)`. pieces: from the text on.
fn given(pieces: &[(usize, Piece)]) -> BTreeSet<String> {
    let (mut depth, mut out) = (0, BTreeSet::new());
    for (at, (_, piece)) in pieces.iter().enumerate() {
        match piece {
            Piece::Sign('(' | '[' | '{') => depth += 1,
            Piece::Sign(')') if depth == 0 => break,
            Piece::Sign(')' | ']' | '}') => depth -= 1,
            Piece::Sign(',') if depth == 0 => {
                // r#where
                let raw = matches!(pieces.get(at + 2), Some((_, Piece::Sign('#'))));
                if let Some((_, Piece::Word(name))) = pieces.get(at + if raw { 3 } else { 1 }) {
                    out.insert(name.clone());
                }
            }
            _ => {}
        }
    }
    out
}

/// The names in a text, as in "{size} of {size2:,}".
fn names(text: &str) -> BTreeSet<String> {
    let text = text.replace("{{", "").replace("}}", "");
    text.split('{').skip(1).filter_map(|part| part.split_once('}')).map(|(name, _)| name.split(':').next().unwrap_or(name).to_string()).collect()
}

fn quoted(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"").replace('\t', "\\t");
    let mut rows: Vec<String> = text.split('\n').map(|row| format!("{row}\\n")).collect();
    let last = rows.pop().unwrap_or_default();
    let last = last.trim_end_matches("\\n");
    if !last.is_empty() || rows.is_empty() {
        rows.push(last.into());
    }
    if rows.len() == 1 {
        format!("\"{}\"", rows[0])
    } else {
        format!("\"\"\n{}", rows.iter().map(|r| format!("\"{r}\"")).collect::<Vec<_>>().join("\n"))
    }
}

/// Does this language have one form for one and one for many? The app knows no more than these.
fn two_forms(file: &str) -> bool {
    let number = |line: &str| line.split_once("nplurals=")?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok();
    file.lines().filter(|line| line.contains("Plural-Forms:")).find_map(number).is_none_or(|n| n <= 2)
}

/// The file of a language, with these texts and what is translated of them.
fn renewed(old: &str, texts: &[Text]) -> String {
    // what a translator wrote for a text, finished or not, with remarks such as "#, fuzzy"
    let mut done: HashMap<String, (Vec<String>, String)> = HashMap::new();
    for (block, mut parts, forms) in words::blocks(old) {
        let remarks = block.lines().filter(|l| l.starts_with('#') && !["#:", "#~", "#|"].iter().any(|s| l.starts_with(s)));
        if let Some(english) = parts.remove("msgid") {
            done.insert(english, (forms, remarks.map(|l| format!("{l}\n")).collect()));
        }
    }
    let head = old.split("\n\n").next().unwrap_or_default().trim_end();
    let mut out = vec![head.to_string()];
    for text in texts {
        let (forms, remarks) = done.get(&text.english).cloned().unwrap_or_default();
        let form = |n: usize| quoted(forms.get(n).map_or("", |f| f));
        let several = match &text.several {
            Some(several) => format!("msgid_plural {}\nmsgstr[0] {}\nmsgstr[1] {}", quoted(several), form(0), form(1)),
            None => format!("msgstr {}", if forms.len() == 1 { form(0) } else { quoted("") }),
        };
        out.push(format!("{remarks}#: {}\nmsgid {}\n{several}", text.place, quoted(&text.english)));
    }
    out.join("\n\n") + "\n"
}

/// Translations with other names in them than the English text has.
fn mistakes(file: &str) -> Vec<String> {
    let mut out = vec![];
    for (_, parts, forms) in words::blocks(file) {
        let Some(english) = parts.get("msgid").filter(|text| !text.is_empty()) else { continue };
        let several = parts.get("msgid_plural").map(|s| names(s)).unwrap_or_default();
        let all: BTreeSet<String> = names(english).union(&several).cloned().collect();
        for form in forms.iter().filter(|f| !f.is_empty()) {
            // "1 file" can do without the number
            let missing = all.difference(&names(form)).any(|name| name != "n" || several.is_empty());
            if missing || !names(form).is_subset(&all) {
                out.push(format!("{english:?}: {form:?} has other names in braces"));
            }
        }
    }
    out
}

fn sources(folder: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            sources(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("tests.rs") && !path.ends_with("fake.rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Every text of the app, once each, in the order of the files.
fn all() -> Result<(Vec<Text>, Vec<String>)> {
    let mut files = vec![];
    for part in ["crates/crew/src", "crates/tux-crew/src"] {
        sources(&root().join(part), &mut files)?;
    }
    files.sort();
    let (mut out, mut wrong) = (Vec::<Text>::new(), vec![]);
    let mut places: HashMap<String, usize> = HashMap::new();
    for path in files {
        let (texts, problems) = collect(&path.display().to_string(), &fs::read_to_string(&path)?);
        wrong.extend(problems);
        for text in texts.into_iter().filter(|text| !text.english.trim().is_empty()) {
            match places.get(&text.english) {
                Some(at) if out[*at].several.is_none() => out[*at].several = text.several,
                Some(_) => {}
                None => {
                    places.insert(text.english.clone(), out.len());
                    out.push(text);
                }
            }
        }
    }
    let outside = FROM_OUTSIDE.iter().filter(|text| !places.contains_key(**text));
    out.extend(outside.map(|text| Text { english: text.to_string(), several: None, place: "the kernel, and package managers".into() }));
    Ok((out, wrong))
}

pub fn update() -> Result<()> {
    let (texts, mut wrong) = all()?;
    for language in words::languages().iter().filter(|l| l.code != words::ENGLISH) {
        let path = root().join("crates/crew/languages").join(format!("{}.po", language.code));
        let file = renewed(&fs::read_to_string(&path)?, &texts);
        fs::write(&path, &file)?;
        let done = words::read(&file).1;
        println!("{}: {} of {}", language.code, texts.iter().filter(|t| done.contains_key(&t.english)).count(), texts.len());
        if !two_forms(&file) {
            wrong.push(format!("{}.po: the app can only tell one from many, and this language has more forms", language.code));
        }
        wrong.extend(mistakes(&file).into_iter().map(|problem| format!("{}.po: {problem}", language.code)));
    }
    if wrong.is_empty() { Ok(()) } else { Err(wrong.join("\n").into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(file: &str, code: &str) -> Vec<String> {
        collect(file, code).0.into_iter().map(|t| t.english).collect()
    }

    #[test]
    fn a_language_with_three_forms() {
        assert!(two_forms("\"Plural-Forms: nplurals=2; plural=(n != 1);\\n\"") && two_forms("nothing about it"));
        assert!(!two_forms("\"Plural-Forms: nplurals=3; plural=(n==1 ? 0 : 2);\\n\""));
    }

    #[test]
    fn finds_the_texts_in_the_code() {
        let code = r##"
            // tr!("a remark")
            let a = tr!("Say \"{it}\"\nnow", it = '"');
            let b = trn!("{n} file", "{n} files", 3);
            let c = (word!("a table"), r#"raw "text""#, 'x', "tr!(\"inside\")");
            let d = tr!(
                "over two \
                 lines {r#where}", r#where = f(1, two),
            );
#[cfg(test)]
mod tests {
            tr!("only a test");
"##;
        let (texts, _) = collect("src/a.rs", code);
        assert_eq!(
            texts.iter().map(|t| t.english.as_str()).collect::<Vec<_>>(),
            ["Say \"{it}\"\nnow", "{n} file", "a table", "over two lines {r#where}"]
        );
        assert_eq!(texts[1].several.as_deref(), Some("{n} files"));
        assert_eq!(texts[0].place, "a.rs");
    }

    #[test]
    fn knows_the_pages_and_the_lines_of_system_info() {
        assert_eq!(found("tux-crew/src/pages/mod.rs", r#"("BIG FILES", "x", "CHECK-UP", "Folder")"#), ["Big files", "Check-up"]);
        let code = r#"s.add("Made by", "MHz"); s.add("SwapTotal", format!("Speed {}", 1)); s.add("Error correction (ECC)", yes())"#;
        assert_eq!(found("crew/src/hwinfo/memory.rs", code), ["Made by", "Error correction (ECC)"]);
        assert!(found("crew/src/checks.rs", code).is_empty());
    }

    #[test]
    fn tells_what_nobody_can_translate() {
        let wrong = |code| collect("a.rs", code).1;
        assert_eq!(wrong("\ntr!(name)"), ["a.rs:2: not a text, so nobody can translate it"]);
        assert_eq!(wrong(r#"tr!("{a} of {b}", a = f(x, b))"#), ["a.rs:1: {b} has no value"]);
        assert!(wrong(r#"tr!("{a} of {b:,}", a, b = 2); trn!("{n} of {where}", "{n}", 3, r#where = 1); tr!("a {brace}")"#).is_empty());
    }

    #[test]
    fn keeps_the_translations_and_drops_what_is_gone() {
        let old = "# by hand\nmsgid \"\"\nmsgstr \"\"\n\"Language: de\\n\"\n\n#: x.py\nmsgid \"Yes\"\nmsgstr \"Ja\"\n\n#, fuzzy\nmsgid \"No\"\nmsgstr \"Ne\"\n\n#: x.py\nmsgid \"Gone\"\nmsgstr \"Weg\"\n";
        let text = |english: &str, several: Option<&str>| Text { english: english.into(), several: several.map(Into::into), place: "a.rs".into() };
        let new = renewed(old, &[text("No", None), text("Yes", None), text("{n} \"file\"", Some("{n}\nfiles"))]);
        assert_eq!(
            new,
            "# by hand\nmsgid \"\"\nmsgstr \"\"\n\"Language: de\\n\"\n\n#, fuzzy\n#: a.rs\nmsgid \"No\"\nmsgstr \"Ne\"\n\n#: a.rs\nmsgid \"Yes\"\nmsgstr \"Ja\"\n\n#: a.rs\nmsgid \"{n} \\\"file\\\"\"\nmsgid_plural \"\"\n\"{n}\\n\"\n\"files\"\nmsgstr[0] \"\"\nmsgstr[1] \"\"\n"
        );
        assert_eq!(renewed(&new, &[text("No", None)]).matches("fuzzy").count(), 1);
    }

    #[test]
    fn finds_translations_with_other_names() {
        let file = "msgid \"{a} of {b}\"\nmsgstr \"{a} von {c}\"\n\nmsgid \"{n} file\"\nmsgid_plural \"{n} files\"\nmsgstr[0] \"eine Datei\"\nmsgstr[1] \"{n} Dateien\"\n";
        assert_eq!(mistakes(file), ["\"{a} of {b}\": \"{a} von {c}\" has other names in braces"]);
    }

    #[test]
    fn every_text_in_the_app_can_be_translated() {
        assert_eq!(all().unwrap().1, Vec::<String>::new());
    }
}
