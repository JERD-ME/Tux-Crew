// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The texts of the app in other languages. The code holds the English ones: `tr!` looks for another, and gives the English one when there is none.
//!
//! The translations are in languages/*.po, a format that every translation program knows. `cargo xtask words` puts new texts there.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

pub const ENGLISH: &str = "en";
const FILES: [(&str, &str); 4] = [
    ("de", include_str!("../languages/de.po")),
    ("es", include_str!("../languages/es.po")),
    ("fr", include_str!("../languages/fr.po")),
    ("pt_BR", include_str!("../languages/pt_BR.po")),
];

/// `tr!("{size} free", size = human(n))`. A name alone stands for the variable of that name: `tr!("{path} is gone", path)`.
/// A word that means something in Rust is written as r#where, and stands as {where} in the text.
#[macro_export]
macro_rules! tr {
    ($text:expr $(,)?) => { $crate::words::tr($text, &[]) };
    ($text:expr, $($name:ident $(= $value:expr)?),+ $(,)?) => { $crate::words::tr($text, &[$((stringify!($name).trim_start_matches("r#"), $crate::shown!($name $(, $value)?))),+]) };
}

/// A text in a table, that is only looked up when it is shown. Says to the translators that there is one.
#[macro_export]
macro_rules! word {
    ($text:literal) => {
        $text
    };
}

/// For what is counted: `trn!("{n} file", "{n} files", count)`. {n} is the number.
#[macro_export]
macro_rules! trn {
    ($one:expr, $several:expr, $n:expr $(,)?) => { $crate::words::trn($one, $several, $n as u64, &[]) };
    ($one:expr, $several:expr, $n:expr, $($name:ident $(= $value:expr)?),+ $(,)?) => {
        $crate::words::trn($one, $several, $n as u64, &[$((stringify!($name).trim_start_matches("r#"), $crate::shown!($name $(, $value)?))),+])
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! shown {
    ($name:ident) => {
        $crate::words::Show::show(&$name)
    };
    ($name:ident, $value:expr) => {
        $crate::words::Show::show(&$value)
    };
}

/// What can stand in a text. It decides how "{n:,}" or "{at:%H:%M}" looks.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Whole(i128),
    Real(f64),
    /// Seconds since 1970, shown in the time zone of the PC.
    Moment(f64),
}

pub trait Show {
    fn show(&self) -> Value;
}

/// A point in time, for `tr!("since {at:%H:%M}", at = Moment(seconds))`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Moment(pub f64);

impl Show for Moment {
    fn show(&self) -> Value {
        Value::Moment(self.0)
    }
}
impl<T: Show + ?Sized> Show for &T {
    fn show(&self) -> Value {
        (**self).show()
    }
}
macro_rules! show {
    ($($kind:ty => $make:expr),+ $(,)?) => { $(impl Show for $kind { fn show(&self) -> Value { #[allow(clippy::redundant_closure_call)] ($make)(self) } })+ };
}
show! {
    str => |s: &str| Value::Text(s.into()), String => |s: &String| Value::Text(s.clone()), Cow<'_, str> => |s: &Cow<'_, str>| Value::Text(s.to_string()),
    char => |c: &char| Value::Text(c.to_string()), Path => |p: &Path| Value::Text(p.display().to_string()), PathBuf => |p: &PathBuf| Value::Text(p.display().to_string()),
    std::io::Error => |e: &std::io::Error| Value::Text(crate::text::reason(e)),
    f32 => |n: &f32| Value::Real(*n as f64), f64 => |n: &f64| Value::Real(*n),
    u8 => |n: &u8| Value::Whole(*n as i128), u16 => |n: &u16| Value::Whole(*n as i128), u32 => |n: &u32| Value::Whole(*n as i128), u64 => |n: &u64| Value::Whole(*n as i128),
    usize => |n: &usize| Value::Whole(*n as i128), i32 => |n: &i32| Value::Whole(*n as i128), i64 => |n: &i64| Value::Whole(*n as i128), isize => |n: &isize| Value::Whole(*n as i128),
}

impl Value {
    /// spec: what stands behind the colon. None: this kind of value has no such form.
    fn written(&self, spec: &str) -> Option<String> {
        Some(match (self, spec) {
            (Value::Text(s), "") => s.clone(),
            (Value::Whole(n), "") => n.to_string(),
            (Value::Whole(n), ",") => thousands(*n),
            (Value::Whole(n), "o") => format!("{n:o}"),
            (Value::Whole(n), _) => Value::Real(*n as f64).written(spec)?,
            (Value::Real(x), "") => x.to_string(),
            (Value::Real(x), _) => format!("{x:.*}", spec.strip_prefix('.')?.strip_suffix('f')?.parse().ok()?),
            (Value::Moment(at), _) if spec.starts_with('%') => crate::text::date(*at, spec),
            _ => return None,
        })
    }
}

/// 1234567 as 1,234,567
pub fn thousands(n: i128) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::from(if n < 0 { "-" } else { "" });
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Puts the values where their names stand. "{{" is a brace. None: there is a name without a value, or a form that doesn't fit.
fn filled(text: &str, values: &[(&str, Value)]) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        let brace = &rest[at..=at];
        rest = &rest[at + 1..];
        if let Some(later) = rest.strip_prefix(brace) {
            out.push_str(brace);
            rest = later;
        } else if brace == "}" {
            return None;
        } else {
            let (inside, later) = rest.split_once('}')?;
            let (name, spec) = inside.split_once(':').unwrap_or((inside, ""));
            out.push_str(&values.iter().find(|(n, _)| *n == name)?.1.written(spec)?);
            rest = later;
        }
    }
    out.push_str(rest);
    Some(out)
}

fn fill(text: &str, english: &str, values: &[(&str, Value)]) -> String {
    if values.is_empty() {
        return text.into();
    }
    // the second one: a mistake in the translation. The third: one in the code, and a brace is better than no text
    filled(text, values).or_else(|| filled(english, values)).unwrap_or_else(|| english.into())
}

/// The English text, and its translation or the forms for one and for several.
type Texts = HashMap<String, Vec<String>>;

struct Tongue {
    code: &'static str,
    texts: Texts,
    /// Of French and Brazilian: 0 is "one" as well.
    zero_is_one: bool,
}

static NOW: RwLock<Option<Arc<Tongue>>> = RwLock::new(None);

fn tongue() -> Option<Arc<Tongue>> {
    NOW.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn tr(text: &str, values: &[(&str, Value)]) -> String {
    let now = tongue();
    fill(now.as_ref().and_then(|t| t.texts.get(text)).map_or(text, |forms| &forms[0]), text, values)
}

pub fn trn(one: &str, several: &str, n: u64, more: &[(&str, Value)]) -> String {
    let english = if n == 1 { one } else { several };
    let now = tongue();
    let text = now.as_ref().and_then(|t| t.texts.get(one)?.get(usize::from(!(n == 1 || n == 0 && t.zero_is_one)))).map_or(english, |s| s);
    let mut values = vec![("n", n.show())];
    values.extend_from_slice(more);
    fill(text, english, &values)
}

/// The name of a page, or of a group of them, as it is written in a sentence. The code calls it "BIG FILES", and the menu shows it in capitals.
pub fn page_name(name: &str) -> String {
    match name {
        // System info has a line "Power" too, in watts. Most languages have another word for that
        "POWER" => tr!("Power (page)").replace(" (page)", ""),
        "TASK MANAGER" => tr!("Task Manager"),
        "WHAT IS WRONG" => tr!("What's wrong?"),
        "APPS & SOURCES" => tr!("Apps & Sources"),
        "DATE & TIME" => tr!("Date & Time"),
        "MOVE TO A NEW PC" => tr!("Move to a new PC"),
        "WRITE A USB STICK" => tr!("Write a USB stick"),
        _ => tr(&capital(name), &[]),
    }
}

/// "BIG FILES" as "Big files"
pub fn capital(name: &str) -> String {
    let mut letters = name.chars();
    letters.next().map(|c| c.to_uppercase().chain(letters.flat_map(char::to_lowercase)).collect()).unwrap_or_default()
}

/// A sentence that becomes a part of another one. In German, a capital letter can belong to the word.
pub fn inside(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) if current() != "de" => first.to_lowercase().chain(letters).collect(),
        _ => text.into(),
    }
}

pub fn current() -> &'static str {
    tongue().map_or(ENGLISH, |t| t.code)
}

/// The entries of a .po file: as they are written, their parts, such as msgid, and the translations in them.
pub fn blocks(file: &str) -> Vec<(String, HashMap<String, String>, Vec<String>)> {
    let mut out = Vec::new();
    let mut lines = file.lines().peekable();
    while lines.peek().is_some() {
        let block: Vec<&str> = lines.by_ref().take_while(|line| !line.trim().is_empty()).collect();
        if block.is_empty() {
            continue;
        }
        let (mut parts, mut key) = (HashMap::<String, String>::new(), String::new());
        for line in &block {
            let Some((word, rest)) = line.split_once('"') else { continue };
            let word = word.trim();
            if !(word.is_empty() || word == "msgid" || word == "msgid_plural" || word.starts_with("msgstr")) {
                continue;
            }
            let Some(text) = rest.trim_end().strip_suffix('"') else { continue };
            if !word.is_empty() {
                key = word.into();
            }
            parts.entry(key.clone()).or_default().push_str(&unescaped(text));
        }
        let mut names: Vec<&String> = parts.keys().filter(|k| k.starts_with("msgstr")).collect();
        names.sort();
        let forms = names.into_iter().map(|k| parts[k].clone()).collect();
        out.push((block.join("\n"), parts, forms));
    }
    out
}

fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut letters = text.chars();
    while let Some(c) = letters.next() {
        match (c, if c == '\\' { letters.next() } else { None }) {
            (_, Some('n')) => out.push('\n'),
            (_, Some('t')) => out.push('\t'),
            (_, Some(other)) => {
                if !matches!(other, '"' | '\\') {
                    out.push('\\');
                }
                out.push(other);
            }
            (c, None) => out.push(c),
        }
    }
    out
}

/// The head and the texts of a file. What is marked as unsure or not translated yet is left out.
pub fn read(file: &str) -> (HashMap<String, String>, HashMap<String, Vec<String>>) {
    let (mut head, mut texts) = (HashMap::new(), Texts::new());
    for (block, mut parts, forms) in blocks(file) {
        match parts.remove("msgid") {
            Some(id) if id.is_empty() => {
                if let Some(first) = forms.first() {
                    head = first.lines().filter_map(|line| line.split_once(": ")).map(|(a, b)| (a.into(), b.into())).collect();
                }
            }
            Some(id)
                if !forms.is_empty()
                    && forms.iter().all(|f| !f.is_empty())
                    && !block.lines().any(|line| line.starts_with("#,") && line.contains("fuzzy")) =>
            {
                texts.insert(id, forms);
            }
            _ => {}
        }
    }
    (head, texts)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Language {
    pub code: &'static str,
    /// In the language itself.
    pub name: String,
    /// By a person who speaks it.
    pub reviewed: bool,
}

pub fn languages() -> Vec<Language> {
    let mut found: Vec<Language> = FILES
        .iter()
        .map(|(code, file)| {
            let (head, _) = read(file.split_once("\n\n").map_or(*file, |(first, _)| first));
            Language {
                code,
                name: head.get("Language-Name").map_or(*code, |n| n).to_string(),
                reviewed: head.get("X-Reviewed").is_some_and(|w| w == "yes"),
            }
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.insert(0, Language { code: ENGLISH, name: "English".into(), reviewed: true });
    found
}

/// The code of a language that the app has.
pub fn known(code: &str) -> Option<&'static str> {
    if code == ENGLISH { Some(ENGLISH) } else { FILES.iter().find(|(c, _)| *c == code).map(|(c, _)| *c) }
}

/// The language that the user has chosen. choice: the file that says it.
pub fn chosen(choice: &Path) -> &'static str {
    std::fs::read_to_string(choice).ok().and_then(|code| known(code.trim())).unwrap_or(ENGLISH)
}

/// For the next start: many texts are made when the app starts.
pub fn choose(choice: &Path, code: &str) -> std::io::Result<()> {
    if let Some(folder) = choice.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(choice, format!("{code}\n"))
}

/// The language of the desktop, if there is a translation.
pub fn of_system(env: impl Fn(&str) -> Option<String>) -> &'static str {
    let get = |name: &str| env(name).filter(|v| !v.is_empty());
    let place = get("LC_ALL").or_else(|| get("LC_MESSAGES")).or_else(|| get("LANG")).unwrap_or_else(|| "C".into());
    if matches!(place.split('.').next(), Some("C" | "POSIX")) && get("LC_ALL").is_some() {
        return ENGLISH;
    }
    let wanted = get("LANGUAGE").unwrap_or_default();
    for one in wanted.split(':').chain([place.as_str()]) {
        let full = one.split(['.', '@']).next().unwrap_or_default();
        let short = full.split('_').next().unwrap_or_default();
        let relative = || FILES.iter().find(|(c, _)| !short.is_empty() && c.starts_with(&format!("{short}_"))).map(|(c, _)| *c);
        if let Some(code) = known(full).or_else(|| known(short)).or_else(relative) {
            return code;
        }
    }
    ENGLISH
}

/// From now on, all texts are in this language.
pub fn choose_now(code: &str) {
    let new = FILES.iter().find(|(c, _)| *c == code).map(|(code, file)| {
        let (head, texts) = read(file);
        Arc::new(Tongue { code, texts, zero_is_one: head.get("Plural-Forms").is_some_and(|rule| rule.contains("n > 1")) })
    });
    *NOW.write().unwrap_or_else(|e| e.into_inner()) = new;
}

/// "a", "b" and 3 more
pub fn some_of(names: &[String], most: usize) -> String {
    let shown = names[..names.len().min(most)].join(", ");
    if names.len() > most { shown + &crate::tr!(" and {n} more", n = names.len() - most) } else { shown }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Only here, because the language is the same for the whole program: other tests run at the same time and expect English
    fn in_language(code: &str, text: &str, values: &[(&str, Value)]) -> String {
        let (_, texts) = read(FILES.iter().find(|(c, _)| *c == code).unwrap().1);
        fill(texts.get(text).map_or(text, |f| &f[0]), text, values)
    }

    #[test]
    fn english_is_what_stands_in_the_code() {
        assert_eq!(tr!("Close"), "Close");
        assert_eq!(tr!("{size} free", size = "3 GB"), "3 GB free");
        assert_eq!(trn!("{n:,} file", "{n:,} files", 1), "1 file");
        assert_eq!(trn!("{n:,} file", "{n:,} files", 12345), "12,345 files");
        let path = Path::new("/a b");
        assert_eq!(tr!("{path} is gone, {n} left", path, n = 2u8), "/a b is gone, 2 left");
        assert_eq!(tr!("{where} is slow", r#where = "It"), "It is slow");
    }

    #[test]
    fn a_text_without_values_is_left_as_it_is() {
        assert_eq!(tr!("{this} stays"), "{this} stays");
    }

    #[test]
    fn forms_of_numbers() {
        assert_eq!(tr!("{a:.0f} {b:.1f} {c:o} {d:,}", a = 2.6, b = 3u8, c = 0o755, d = -1234567i64), "3 3.0 755 -1,234,567");
        assert_eq!(tr!("{{{n}}}", n = 1), "{1}");
    }

    #[test]
    fn translated() {
        assert_eq!(in_language("de", "Close", &[]), "Schließen");
        assert_eq!(in_language("de", "{size} of {size2} are free.", &[("size", "1".show()), ("size2", "2".show())]), "1 von 2 sind frei.");
    }

    #[test]
    fn a_mistake_in_a_translation_means_english() {
        assert_eq!(fill("{sise} frei", "{size} free", &[("size", "1".show())]), "1 free");
        assert_eq!(fill("{size frei", "{size} free", &[("size", "1".show())]), "1 free");
        assert_eq!(fill("{size:%H} frei", "{size} free", &[("size", "1".show())]), "1 free");
    }

    #[test]
    fn unsure_and_empty_texts_are_left_out() {
        let (_, texts) =
            read("#, fuzzy\nmsgid \"a\"\nmsgstr \"b\"\n\nmsgid \"c\"\nmsgstr \"\"\n\nmsgid \"d\"\n\"e\"\nmsgstr \"f\\n\"\n\"\\\"g\\\"\"\n");
        assert_eq!(texts, HashMap::from([("de".to_string(), vec!["f\n\"g\"".to_string()])]));
    }

    #[test]
    fn the_choice_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a/language");
        assert_eq!(chosen(&file), ENGLISH);
        choose(&file, "de").unwrap();
        assert_eq!(chosen(&file), "de");
        std::fs::write(&file, "xx\n").unwrap();
        assert_eq!(chosen(&file), ENGLISH);
    }

    #[test]
    fn the_system_language() {
        let asked = |vars: &'static [(&str, &str)]| of_system(|name| vars.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string()));
        assert_eq!(asked(&[("LANG", "de_AT.UTF-8")]), "de");
        assert_eq!(asked(&[("LANG", "pt_PT.UTF-8")]), "pt_BR");
        assert_eq!(asked(&[("LANG", "nl_NL.UTF-8"), ("LANGUAGE", "nl:fr")]), "fr");
        assert_eq!(asked(&[("LC_ALL", "C"), ("LANGUAGE", "de")]), "en");
        assert_eq!(asked(&[("LANG", "ja_JP.UTF-8")]), "en");
        assert_eq!(asked(&[]), "en");
    }

    #[test]
    fn all_languages_can_be_read() {
        let names: Vec<_> = languages().into_iter().map(|l| (l.code, l.name)).collect();
        assert_eq!(names[0].0, "en");
        assert_eq!(names.len(), 5);
        assert!(names.contains(&("de", "Deutsch".into())));
        for (code, file) in FILES {
            assert!(read(file).1.len() > 1000, "{code}");
        }
    }

    #[test]
    fn names_of_pages() {
        assert_eq!((capital("BIG FILES"), inside("Not now")), ("Big files".into(), "not now".into()));
        assert_eq!(
            (page_name("SYSTEM INFO"), page_name("TASK MANAGER"), page_name("POWER")),
            ("System info".into(), "Task Manager".into(), "Power".into())
        );
    }
}
