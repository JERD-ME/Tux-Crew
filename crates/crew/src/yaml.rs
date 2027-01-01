// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Files with settings in YAML, as other programs write them: reading one, and changing a single value in it. Only the lines of that value change.
//! After that, the whole text is read again: if anything else in it is different now, there is no new text.

use serde_json::{Map, Value as Json};
use yaml_rust2::{Yaml, YamlLoader};

/// No file with settings is longer.
const LONGEST: usize = 4 << 20;

fn plain(value: &Yaml) -> Option<Json> {
    Some(match value {
        Yaml::Null => Json::Null,
        Yaml::Boolean(on) => Json::Bool(*on),
        Yaml::Integer(n) => Json::from(*n),
        Yaml::Real(text) => text.parse().ok().and_then(serde_json::Number::from_f64).map_or_else(|| Json::String(text.clone()), Json::Number),
        Yaml::String(text) => Json::String(text.clone()),
        Yaml::Array(all) => Json::Array(all.iter().map(plain).collect::<Option<_>>()?),
        Yaml::Hash(all) => {
            let name = |key: &Yaml| match key {
                Yaml::String(text) | Yaml::Real(text) => Some(text.clone()), // 1e3 isn't a number for everybody
                Yaml::Integer(n) => Some(n.to_string()),
                Yaml::Boolean(on) => Some(on.to_string()),
                _ => None,
            };
            Json::Object(all.iter().map(|(key, value)| Some((name(key)?, plain(value)?))).collect::<Option<_>>()?)
        }
        Yaml::Alias(_) | Yaml::BadValue => return None,
    })
}

/// None: it isn't YAML, or it is more than one document. An empty text is a table with nothing in it.
pub fn read(text: &str) -> Option<Json> {
    if text.len() > LONGEST {
        return None;
    }
    let all = YamlLoader::load_from_str(text).ok()?;
    match &all[..] {
        [] | [Yaml::Null] => Some(Json::Object(Map::new())),
        [one] => plain(one),
        _ => None,
    }
}

/// The value at the end of this way.
pub fn at<'a>(all: &'a Json, way: &[&str]) -> Option<&'a Json> {
    way.iter().try_fold(all, |table, key| table.as_object()?.get(*key))
}

/// The same with another value there. None: it is gone. false: something on the way isn't a table.
pub fn change(all: &mut Json, way: &[&str], new: Option<&Json>) -> bool {
    let Some((first, rest)) = way.split_first() else { return false };
    if all.is_null() {
        *all = Json::Object(Map::new());
    }
    let Some(table) = all.as_object_mut() else { return false };
    match (rest.is_empty(), new) {
        (true, Some(new)) => {
            table.insert((*first).into(), new.clone());
            true
        }
        (true, None) => {
            table.shift_remove(*first);
            true
        }
        (false, None) if !table.contains_key(*first) => true,
        (false, _) => change(table.entry(*first).or_insert(Json::Null), rest, new),
    }
}

/// The name of a setting, or a text. In quotation marks, it is a text for every version of YAML: without them, "12:30" is a number for some.
fn quoted(text: &str) -> String {
    let word = text.starts_with(|c: char| c.is_ascii_alphabetic()) && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    const OTHER: [&str; 9] = ["y", "n", "yes", "no", "on", "off", "true", "false", "null"];
    if word && !OTHER.contains(&text.to_lowercase().as_str()) { text.into() } else { Json::String(text.into()).to_string() }
}

fn written(key: &str, value: &Json, indent: usize, step: usize, to: &mut Vec<String>) -> Option<()> {
    let begin = format!("{}{}:", " ".repeat(indent), quoted(key));
    match value {
        Json::Object(all) if !all.is_empty() => {
            to.push(begin);
            all.iter().try_for_each(|(key, value)| written(key, value, indent + step, step, to))?;
        }
        Json::Object(_) => to.push(format!("{begin} {{}}")),
        Json::String(text) => to.push(format!("{begin} {}", quoted(text))),
        Json::Array(_) => return None, // no setting that is changed here has one
        other => to.push(format!("{begin} {other}")),
    }
    Some(())
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn says_nothing(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

/// What stands before the colon of this line.
fn key(line: &str) -> Option<String> {
    let line = line.trim_start();
    let quote = line.chars().next().filter(|c| matches!(c, '"' | '\''));
    let end = match quote {
        Some(quote) => line[1..].find(quote)? + 2,
        None => line.find(": ").or_else(|| line.strip_suffix(':').map(str::len))?,
    };
    line[end..].starts_with(':').then_some(())?;
    read(&format!("{}: 1", &line[..end]))?.as_object()?.keys().next().cloned()
}

/// The remark at the end of this line, with the space before it. "": there is none.
fn remark(line: &str) -> &str {
    let whole = read(line);
    let begins = line.match_indices('#').map(|(at, _)| line[..at].trim_end().len()).find(|at| *at < line.len() && read(&line[..*at]) == whole);
    begins.filter(|_| whole.is_some()).map_or("", |at| &line[at..])
}

/// The lines from the one with this key up to the next one, among these lines of a table.
fn lines_of(lines: &[String], among: std::ops::Range<usize>, wanted: &str) -> Option<(usize, usize)> {
    let own = among.clone().find(|n| !says_nothing(&lines[*n])).map(|n| indent(&lines[n]))?;
    let starts = |n: &usize| !says_nothing(&lines[*n]) && indent(&lines[*n]) == own && !lines[*n].trim_start().starts_with("- ");
    let first = among.clone().filter(starts).find(|n| key(&lines[*n]).as_deref() == Some(wanted))?;
    let next = (first + 1..among.end).find(|n| {
        let line = &lines[*n];
        !line.trim().is_empty() && (indent(line) < own || starts(n))
    });
    Some((first, next.unwrap_or(among.end)))
}

/// The text with another value there. new: None takes the setting away. None: this can't be done without changing something else.
pub fn with(text: &str, way: &[&str], new: Option<&Json>) -> Option<String> {
    let mut wanted = read(text)?;
    if at(&wanted, way) == new {
        return Some(text.into());
    }
    // the lines of a table can have remarks between them
    if let (Some(Json::Object(old)), Some(Json::Object(new))) = (at(&wanted, way), new)
        && !old.is_empty()
        && !new.is_empty()
        && let Some(text) = one_by_one(text, way, old, new)
    {
        return Some(text);
    }
    if !change(&mut wanted, way, new) {
        return None;
    }
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let begins = lines.iter().position(|line| line.trim_end() == "---").map_or(0, |n| n + 1);
    if lines[begins..].iter().all(|line| says_nothing(line) || line.trim() == "{}") {
        lines.retain(|line| line.trim() != "{}");
    }
    let step = lines.iter().filter(|line| !says_nothing(line) && !line.trim_start().starts_with('-')).map(|line| indent(line)).find(|n| *n > 0);
    let step = step.unwrap_or(2);
    let (mut among, mut deep) = (begins..lines.len(), 0);
    for (n, name) in way.iter().enumerate() {
        let last = n + 1 == way.len();
        let place = lines_of(&lines, among.clone(), name);
        // from here on, all of it is new
        let rest = |new: &Json| way[n + 1..].iter().rev().fold(new.clone(), |inner, key| Json::Object(Map::from_iter([((*key).to_string(), inner)])));
        let Some((first, end)) = place else {
            let mut made = vec![];
            written(name, &rest(new?), deep, step, &mut made)?;
            let mut to = among.end;
            while to > among.start && lines[to - 1].trim().is_empty() {
                to -= 1;
            }
            if to > among.start && lines[to - 1].trim_end() == "..." {
                to -= 1;
            }
            lines.splice(to..to, made);
            break;
        };
        let inner = (first + 1..end).find(|n| !says_nothing(&lines[*n])).map(|n| indent(&lines[n])).filter(|inner| *inner > deep);
        let is_table = lines[first].trim_end().ends_with(':') && inner.is_some();
        if last || !is_table {
            let mut made = vec![];
            if let Some(new) = new {
                written(name, &rest(new), deep, step, &mut made)?;
            }
            let mut end = end;
            while end > first + 1 && says_nothing(&lines[end - 1]) {
                end -= 1; // it belongs to what comes next
            }
            if let ([one], true) = (&mut made[..], end == first + 1) {
                one.push_str(remark(&lines[first]));
            }
            lines.splice(first..end, made);
            break;
        }
        (among, deep) = (first + 1..end, inner.unwrap_or(deep + step));
    }
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let new = lines.join(end) + end;
    let same = read(&new)?;
    // a table that has lost its last setting is empty for one reader, and nothing for the other
    let fits = same == wanted || without_nothing(&same) == without_nothing(&wanted);
    fits.then_some(new)
}

/// The text with another table there, of which only those lines are written that are different.
fn one_by_one(text: &str, way: &[&str], old: &Map<String, Json>, new: &Map<String, Json>) -> Option<String> {
    let gone = old.keys().filter(|key| !new.contains_key(*key)).map(|key| (key, None));
    let mut text = text.to_string();
    for (key, value) in new.iter().map(|(key, value)| (key, Some(value))).chain(gone) {
        text = with(&text, &[way, &[key.as_str()]].concat(), value)?;
    }
    Some(text)
}

/// The same without tables that have nothing in them.
fn without_nothing(all: &Json) -> Json {
    match all {
        Json::Object(table) => {
            let mut table: Map<String, Json> = table.iter().map(|(key, value)| (key.clone(), without_nothing(value))).collect();
            table.retain(|_, value| !value.is_null() && value.as_object().is_none_or(|inner| !inner.is_empty()));
            Json::Object(table)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const GAME: &str = "game:\n  args: -windowed\n  exe: /home/alex/Games/example/run.exe\n  prefix: /home/alex/Games/example\ngame_slug: example\nsystem:\n  env:\n    A: '1'\n    NOTE: 'a text that goes\n\n      on: here'\n  gamemode: false\nwine:\n  version: lutris-GE-Proton8-26-x86_64\n";

    #[test]
    fn reading() {
        let all = read(GAME).unwrap();
        assert_eq!(at(&all, &["system", "env", "A"]), Some(&json!("1")));
        assert_eq!(at(&all, &["system", "gamemode"]), Some(&json!(false)));
        assert_eq!(at(&all, &["system", "env", "NOTE"]), Some(&json!("a text that goes\non: here")));
        assert_eq!(at(&all, &["game", "exe", "more"]), None);
        assert_eq!((read(""), read("a: [")), (Some(json!({})), None));
    }

    #[test]
    fn one_value_and_nothing_else() {
        let of = |way: &[&str], new: Json| with(GAME, way, Some(&new)).unwrap();
        assert_eq!(of(&["wine", "version"], json!("GE-Proton10-4")), GAME.replace("lutris-GE-Proton8-26-x86_64", "GE-Proton10-4"));
        assert_eq!(of(&["system", "gamemode"], json!(true)), GAME.replace("gamemode: false", "gamemode: true"));
        assert_eq!(of(&["game", "args"], json!("-w \"a b\" 12:30")), GAME.replace("-windowed", r#""-w \"a b\" 12:30""#));
        // new ones come at the end of their table
        assert_eq!(of(&["system", "mangohud"], json!(true)), GAME.replace("gamemode: false\n", "gamemode: false\n  mangohud: true\n"));
        assert_eq!(of(&["other", "deep", "one"], json!("yes")), format!("{GAME}other:\n  deep:\n    one: \"yes\"\n"));
        // a whole table, with a text of several lines in it
        let env = json!({"B": "2", "C D": "x"});
        let new = of(&["system", "env"], env.clone());
        assert_eq!(new, GAME.replace("    A: '1'\n    NOTE: 'a text that goes\n\n      on: here'\n", "    B: \"2\"\n    \"C D\": x\n"));
        assert_eq!(at(&read(&new).unwrap(), &["system", "env"]), Some(&env));
    }

    #[test]
    fn taking_a_value_away() {
        assert_eq!(with(GAME, &["game", "args"], None).unwrap(), GAME.replace("  args: -windowed\n", ""));
        assert_eq!(with(GAME, &["game", "nothing"], None).unwrap(), GAME);
        assert_eq!(with(GAME, &["nothing", "at", "all"], None).unwrap(), GAME);
        // the last one of a table
        let left = with(GAME, &["wine", "version"], None).unwrap();
        assert_eq!(left, GAME.replace("  version: lutris-GE-Proton8-26-x86_64\n", ""));
        assert_eq!(with(&left, &["wine", "version"], Some(&json!("x"))).unwrap(), GAME.replace("lutris-GE-Proton8-26-x86_64", "x"));
    }

    #[test]
    fn other_ways_to_write_it() {
        let wide = "Environment: Custom\nExternal_Programs:\n    8c1:\n        arguments: ''\n        name: 'Example: 1'\nParameters: {}\nVersioning: false\n";
        let new = with(wide, &["External_Programs", "8c1", "arguments"], Some(&json!("mangohud %command%"))).unwrap();
        assert_eq!(new, wide.replace("arguments: ''", "arguments: \"mangohud %command%\""));
        let new = with(wide, &["Parameters", "mangohud"], Some(&json!(true))).unwrap();
        assert_eq!(new, wide.replace("Parameters: {}", "Parameters:\n    mangohud: true"));
        // lists stand as far left as their name
        let list = "a:\n- one\n- two: 3\nb: 1\n";
        assert_eq!(with(list, &["b"], Some(&json!(2))).unwrap(), "a:\n- one\n- two: 3\nb: 2\n");
        assert_eq!(with(list, &["a"], Some(&json!("x"))).unwrap(), "a: x\nb: 1\n");
        // an empty file, and one with remarks
        assert_eq!(with("", &["a", "b"], Some(&json!(1))).unwrap(), "a:\n  b: 1\n");
        assert_eq!(with("{}\n", &["a"], Some(&json!("off"))).unwrap(), "a: \"off\"\n");
        assert_eq!(with("---\n# mine\na: 1\n\n# more\nb: 2\n", &["a"], Some(&json!(3))).unwrap(), "---\n# mine\na: 3\n\n# more\nb: 2\n");
    }

    #[test]
    fn remarks_and_the_ends_of_lines() {
        let text = "a:\r\n  one: true   # for the laptop\r\n  two: 'x # y' # why\r\n  three: a#b\r\n";
        assert_eq!(with(text, &["a", "one"], Some(&json!(false))).unwrap(), text.replace("true", "false"));
        assert_eq!(with(text, &["a", "two"], Some(&json!("z"))).unwrap(), text.replace("'x # y'", "z"));
        assert_eq!(with(text, &["a", "three"], Some(&json!("z"))).unwrap(), text.replace("a#b", "z"));
    }

    #[test]
    fn remarks_in_a_table() {
        let text = "system:\n  env:\n    # for the laptop\n    A: one   # mine\n    B: two\n    # the last\n    C: three\n";
        let env = |all: Json| with(text, &["system", "env"], Some(&all)).unwrap();
        assert_eq!(env(json!({"A": "x", "B": "two", "C": "three"})), text.replace("one", "x"));
        assert_eq!(env(json!({"A": "one", "C": "three", "D": "four"})), format!("{}    D: four\n", text.replace("    B: two\n", "")));
    }

    #[test]
    fn what_it_leaves_alone() {
        // nothing in there would be the same afterwards
        assert_eq!(with("a: {b: 1, c: 2}\n", &["a", "b"], Some(&json!(3))), None);
        assert_eq!(with("a: text\n", &["a", "b"], Some(&json!(3))), None);
        assert_eq!(with("a: [\n", &["a"], Some(&json!(3))), None);
        assert_eq!(with("a: 1\n---\nb: 2\n", &["a"], Some(&json!(3))), None);
    }
}
