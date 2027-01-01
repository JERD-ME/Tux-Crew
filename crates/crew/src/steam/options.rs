// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Launch options of games. With %command% in them, they are a whole command line, and the game stands where that is: variables and helpers such as
//! gamemoderun before it, options of the game behind it. Without it, all of it are options of the game.

use crate::text::is_printable;
use crate::tr;

pub const GAME: &str = "%command%";
/// Steam takes more, but nobody means it.
pub const LONG: usize = 4000;
/// Programs that people put before a game. Without %command%, the game would get their name as an option, and nothing would happen.
const HELPERS: [&str; 14] = [
    "gamemoderun",
    "mangohud",
    "gamescope",
    "prime-run",
    "obs-gamecapture",
    "obs-vkcapture",
    "strangle",
    "game-performance",
    "env",
    "nice",
    "taskset",
    "vkbasalt",
    "switcherooctl",
    "pw-jack",
];

/// The words of a command line, as they stand there. None: it has more in it than words, or a quotation mark without its end.
pub(super) fn words(text: &str) -> Option<Vec<String>> {
    let (mut all, mut word, mut open) = (vec![], String::new(), None);
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        match (open, c) {
            (None, ' ' | '\t') => {
                if !word.is_empty() {
                    all.push(std::mem::take(&mut word));
                }
                continue;
            }
            (None, ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`' | '#') | (Some('"'), '`') => return None,
            (None, '"' | '\'') => open = Some(c),
            (Some(sign), c) if c == sign => open = None,
            _ => {}
        }
        word.push(c);
        if c == '\\' && open != Some('\'') {
            word.push(rest.next()?);
        }
        if c == '$' && open != Some('\'') && rest.as_str().starts_with('(') {
            return None;
        }
    }
    if open.is_some() {
        return None;
    }
    all.extend(Some(word).filter(|word| !word.is_empty()));
    Some(all)
}

/// The words of a command line as a program gets them, without their quotation marks. None: a shell would do more with it than that.
pub fn plain_words(text: &str) -> Option<Vec<String>> {
    let plain = |word: String| {
        let (mut plain, mut open, mut rest) = (String::new(), None, word.chars().peekable());
        while let Some(c) = rest.next() {
            match (open, c) {
                (None, '"' | '\'') => open = Some(c),
                (Some(sign), c) if c == sign => open = None,
                (None, '\\') => plain.extend(rest.next()),
                // between these marks, it only stands for itself before most signs
                (Some('"'), '\\') if rest.peek().is_some_and(|c| "\"\\$`".contains(*c)) => plain.extend(rest.next()),
                (_, c) => plain.push(c),
            }
        }
        plain
    };
    Some(words(text)?.into_iter().map(plain).collect())
}

/// The name of the variable that this word gives a value to.
pub(crate) fn variable(word: &str) -> Option<&str> {
    let (name, _) = word.split_once('=')?;
    let good = name.bytes().enumerate().all(|(n, b)| b == b'_' || b.is_ascii_alphabetic() || n > 0 && b.is_ascii_digit());
    (good && !name.is_empty()).then_some(name)
}

/// It has more than words in it, so only the user knows what belongs where.
pub(super) fn own_line() -> String {
    tr!("it has a command line of its own, which can only be replaced")
}

fn is_helper(word: &str) -> bool {
    HELPERS.contains(&word.rsplit('/').next().unwrap_or(word))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Parts {
    pub variables: Vec<String>,
    /// What starts the game, such as gamemoderun.
    pub helpers: Vec<String>,
    /// Options of the game itself.
    pub own: Vec<String>,
}

pub(super) fn parts(text: &str) -> Option<Parts> {
    let words = words(text)?;
    if text.matches(GAME).count() > 1 {
        return None;
    }
    let Some(at) = words.iter().position(|word| word == GAME) else {
        // inside a word, only its author knows what it means there
        return (!text.contains(GAME)).then(|| Parts { own: words, ..Parts::default() });
    };
    let first = words.iter().position(|word| variable(word).is_none()).unwrap_or(at);
    Some(Parts { variables: words[..first].into(), helpers: words[first..at].into(), own: words[at + 1..].into() })
}

/// The parts as one line again.
pub(super) fn joined(parts: Parts) -> String {
    let game = (!parts.variables.is_empty() || !parts.helpers.is_empty()).then(|| GAME.to_string());
    parts.variables.into_iter().chain(parts.helpers).chain(game).chain(parts.own).collect::<Vec<_>>().join(" ")
}

/// What is copied from a web page can have signs in it that nobody sees, and that Steam would take for a part of a name.
pub(super) fn seen(text: &str) -> String {
    text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| is_printable(*c)).collect()
}

/// What was typed, ready to use, or why it can't be used.
pub fn checked(typed: &str) -> Result<String, String> {
    let text = typed.trim();
    if text.chars().any(char::is_control) {
        return Err(tr!("Launch options are one line of text."));
    }
    let text = seen(text);
    let text = text.trim();
    if text.len() > LONG {
        return Err(tr!("That is too long for launch options."));
    }
    if text.matches(GAME).count() > 1 {
        return Err(tr!("%command% stands for the game, so it can only be there once."));
    }
    let almost = |word: &str| {
        let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        bare.eq_ignore_ascii_case("command") && word.contains('%') && word != GAME
    };
    let Some(words) = words(text) else {
        // a command line of its own, which is up to the user, as long as its quotation marks fit
        return if closed(text) { Ok(text.into()) } else { Err(tr!("A quotation mark is missing its other half.")) };
    };
    if words.iter().any(|word| almost(word)) {
        return Err(tr!("Steam only knows %command% in exactly this way, with both percent signs and in small letters."));
    }
    if text.contains(GAME) {
        return Ok(text.into());
    }
    let before = |word: &String| variable(word).is_some() || is_helper(word);
    match words.first() {
        // nobody can mean these as options of a game
        Some(_) if words.iter().all(before) => Ok(format!("{text} {GAME}")),
        Some(first) if before(first) => Err(tr!(
            "“{word}” only works before the game. Write %command% where the game belongs, such as: {example}",
            word = first,
            example = format!("{first} {GAME} -novid")
        )),
        _ => Ok(text.into()),
    }
}

/// Does each quotation mark have its other half?
fn closed(text: &str) -> bool {
    let (mut open, mut rest) = (None, text.chars());
    while let Some(c) = rest.next() {
        match (open, c) {
            (Some(sign), c) if c == sign => open = None,
            (None, '"' | '\'') => open = Some(c),
            (_, '\\') if open != Some('\'') && rest.next().is_none() => return false,
            _ => {}
        }
    }
    open.is_none()
}

fn holds(all: &[String], some: &[String]) -> bool {
    some.is_empty() || all.windows(some.len()).any(|part| part == some)
}

/// Options with the words that belong to each, such as "-w 1920" or "-x -10".
fn groups(words: &[String]) -> Vec<Vec<String>> {
    let is_option = |word: &str| word.starts_with(['-', '+']) && !word[1..].starts_with(|c: char| c.is_ascii_digit() || c == '.');
    let mut all: Vec<Vec<String>> = vec![];
    for word in words {
        match all.last_mut() {
            Some(last) if !is_option(word) => last.push(word.clone()),
            _ => all.push(vec![word.clone()]),
        }
    }
    all
}

/// What an option is about, without its value. Many games take commands such as "+set name value" and "+exec file", as often as somebody wants.
fn subject(group: &[String]) -> Vec<&str> {
    let all = || group.iter().map(String::as_str);
    match &*group[0] {
        "+exec" => all().collect(),
        command if command.starts_with('+') && group.len() > 2 => all().take(2).collect(),
        word if word.starts_with(['-', '+']) => vec![word.split_once('=').map_or(word, |(name, _)| name)],
        word => vec![word],
    }
}

/// Without those helpers that are in both and have no settings in either, such as gamemoderun.
fn without_known(new: &[String], old: &[String]) -> Vec<String> {
    let alone = |all: &[String], n: usize| is_helper(&all[n]) && all.get(n + 1).is_none_or(|next| is_helper(next));
    let known = |word: &String| (0..old.len()).any(|n| old[n] == *word && alone(old, n));
    new.iter().enumerate().filter(|(n, word)| !(alone(new, *n) && known(word))).map(|(_, word)| word.clone()).collect()
}

/// The value that `env` gives this variable.
fn after_env<'a>(helpers: &'a mut [String], name: Option<&str>) -> Option<&'a mut String> {
    let env = helpers.iter().position(|word| word.rsplit('/').next() == Some("env"))?;
    helpers[env + 1..].iter_mut().take_while(|word| variable(word).is_some()).find(|word| variable(word) == name)
}

/// Both together: what is new takes the place of the same variable or option, and nothing gets there twice. Or why that can't be done.
pub fn added(old: &str, new: &str) -> Result<String, String> {
    let (old, new) = (old.trim(), new.trim());
    if old.is_empty() || old == GAME {
        return Ok(new.into());
    }
    if new.is_empty() {
        return Ok(old.into());
    }
    let (Some(mut all), Some(mut more)) = (parts(old), parts(new)) else {
        return Err(own_line());
    };
    for word in &more.variables {
        let same = |one: &&mut String| variable(one) == variable(word);
        // the game gets the one behind env
        match after_env(&mut all.helpers, variable(word)).or_else(|| all.variables.iter_mut().find(same)) {
            Some(one) => one.clone_from(word),
            None => all.variables.push(word.clone()),
        }
    }
    if !holds(&all.helpers, &more.helpers) {
        more.helpers = without_known(&more.helpers, &all.helpers);
    }
    if !holds(&all.helpers, &more.helpers) {
        if let Some(twice) = more.helpers.iter().find(|word| is_helper(word) && all.helpers.contains(word)) {
            return Err(tr!("{program} is in there already, with other settings", program = twice));
        }
        // what ends with -- starts whatever comes next
        let at = if more.helpers.last().is_some_and(|word| word == "--") { 0 } else { all.helpers.len() };
        all.helpers.splice(at..at, more.helpers.iter().cloned());
    }
    let (before, new_ones) = (groups(&all.own), groups(&more.own));
    let once = |all: &[Vec<String>], one: &[String]| all.iter().filter(|other| subject(other) == subject(one)).count() == 1;
    let mut own = before.clone();
    for group in new_ones.iter().filter(|group| !before.contains(group)) {
        // what is there several times is meant to be, so nobody knows which one of them to replace
        let single = once(&before, group) && once(&new_ones, group);
        match own.iter_mut().find(|one| single && subject(one) == subject(group)) {
            Some(_) if group.len() == 1 && !group[0].contains('=') => {} // it is there already, with a value
            Some(one) => one.clone_from(group),
            None => own.push(group.clone()),
        }
    }
    let own = own.concat();
    let whole = old.contains(GAME) || new.contains(GAME);
    let game = whole.then(|| GAME.to_string());
    Ok(all.variables.into_iter().chain(all.helpers).chain(game).chain(own).collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_typed() {
        for (typed, right) in [
            ("", ""),
            ("  -novid  -high ", "-novid  -high"),
            ("gamemoderun %command%", "gamemoderun %command%"),
            ("PROTON_LOG=1", "PROTON_LOG=1 %command%"),
            ("MANGOHUD=1 gamemoderun", "MANGOHUD=1 gamemoderun %command%"),
            ("+exec a.cfg", "+exec a.cfg"),
            ("cd /x; %command%", "cd /x; %command%"),
            ("NAME=\"a b\" %command% -x='y'", "NAME=\"a b\" %command% -x='y'"),
            // signs that nobody sees
            ("gamemoderun\u{a0}%command%\u{200b}", "gamemoderun %command%"),
            ("\u{feff}-novid\u{2003}-high", "-novid -high"),
            ("bash -c 'exec \"${@/a/b}\"' -- %command%", "bash -c 'exec \"${@/a/b}\"' -- %command%"),
        ] {
            assert_eq!(checked(typed).as_deref(), Ok(right), "{typed}");
        }
        for (typed, why) in [
            ("a\nb", "one line"),
            ("%command% %command%", "only be there once"),
            ("gamemoderun %COMMAND%", "exactly this way"),
            ("gamemoderun %command", "exactly this way"),
            ("-name \"a", "other half"),
            ("(a \"b", "other half"),
            ("-x \\", "other half"),
            ("gamemoderun -novid", "only works before the game"),
            ("PROTON_LOG=1 -novid", "PROTON_LOG=1 %command% -novid"),
        ] {
            let said = checked(typed).unwrap_err();
            assert!(said.contains(why), "{typed}: {said}");
        }
        assert!(checked(&"a".repeat(5000)).is_err());
    }

    #[test]
    fn old_and_new_together() {
        for (old, new, right) in [
            ("", "-novid", "-novid"),
            ("%command%", "-novid", "-novid"),
            ("-novid", "", "-novid"),
            ("-novid", "-novid -high", "-novid -high"),
            ("-w 1920 -h 1080 -novid", "-w 2560 -h 1440", "-w 2560 -h 1440 -novid"),
            ("-novid", "gamemoderun %command%", "gamemoderun %command% -novid"),
            ("gamemoderun %command% -novid", "-high", "gamemoderun %command% -novid -high"),
            ("gamemoderun %command%", "gamemoderun %command%", "gamemoderun %command%"),
            ("PROTON_LOG=1 %command%", "PROTON_LOG=0 DXVK_HUD=fps %command%", "PROTON_LOG=0 DXVK_HUD=fps %command%"),
            ("gamemoderun %command%", "mangohud %command%", "gamemoderun mangohud %command%"),
            ("mangohud %command%", "gamescope -f -- %command%", "gamescope -f -- mangohud %command%"),
            ("gamescope -f -- %command%", "mangohud %command%", "gamescope -f -- mangohud %command%"),
            ("A=\"x y\" %command% -name 'b c'", "B=1 %command%", "A=\"x y\" B=1 %command% -name 'b c'"),
            ("env A=1 %command%", "B=2 %command%", "B=2 env A=1 %command%"),
            ("env A=1 B=1 %command%", "A=2 %command%", "env A=2 B=1 %command%"),
            // the same option several times
            ("-novid", "+set a 1 +set b 2", "-novid +set a 1 +set b 2"),
            ("-novid", "+exec a.cfg +exec b.cfg", "-novid +exec a.cfg +exec b.cfg"),
            ("+exec a.cfg", "+exec b.cfg", "+exec a.cfg +exec b.cfg"),
            ("+set intro 1 +set b 2", "+set swap 0 +set b 3", "+set intro 1 +set b 3 +set swap 0"),
            ("+fps_max 60", "+fps_max 0", "+fps_max 0"),
            ("-mod a -mod b", "-mod a -mod b", "-mod a -mod b"),
            ("-mod a -mod b", "-mod c", "-mod a -mod b -mod c"),
            ("-x -10", "-y -10", "-x -10 -y -10"),
            ("-x 5", "-x -.5", "-x -.5"),
            ("-window map1", "-window", "-window map1"),
            ("%command% -ResX=1920", "-ResX=2560", "%command% -ResX=2560"),
            ("--width=1920 -novid", "--width=2560 --height=1440", "--width=2560 -novid --height=1440"),
            ("-w 1920", "-w=2560", "-w=2560"),
            // one of the helpers is there already
            ("gamemoderun %command%", "gamemoderun mangohud %command%", "gamemoderun mangohud %command%"),
            ("mangohud %command%", "gamemoderun mangohud %command%", "mangohud gamemoderun %command%"),
            ("mangohud %command%", "gamescope -f -- mangohud %command%", "gamescope -f -- mangohud %command%"),
        ] {
            assert_eq!(added(old, new).as_deref(), Ok(right), "{old} + {new}");
        }
        for (old, new) in [
            ("cd /x && %command%", "-novid"),
            ("-name \"a", "-b"),
            ("a %command% %command%", "-b"),
            ("$(cat x) %command%", "-b"),
            ("a \"%command%\"", "-b"),
        ] {
            assert!(added(old, new).unwrap_err().contains("only be replaced"), "{old}");
        }
        assert!(added("gamescope -w 1920 -- %command%", "gamescope -w 2560 -- %command%").unwrap_err().contains("gamescope is in there"));
    }

    #[test]
    fn adding_twice_is_the_same_as_once() {
        let all = [
            "",
            "-novid",
            "gamemoderun %command%",
            "A=1 B=2 %command% -x 5 +y",
            "gamescope -f -- mangohud %command% -novid",
            "gamemoderun mangohud %command% -x=1",
            "+set a 1 +set a 2 -x -10",
            "-x 3 -x 3 +y 1",
        ];
        for old in all {
            for new in all {
                let Ok(once) = added(old, new) else { continue };
                assert_eq!(added(&once, new).as_deref(), Ok(&once[..]), "{old} + {new}");
            }
        }
    }
}
