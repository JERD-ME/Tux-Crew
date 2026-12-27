// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Patterns for names of packages and of files.

/// Does the whole name fit? Big and small letters count as the same. pattern: like that of `grep -xiE`, with | ( ) [ ] . * + ? and \ before one of
/// them. Only for the lists in this program, never for patterns from outside.
pub fn fits(pattern: &str, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    either(pattern.as_bytes(), name.as_bytes(), &[0]).contains(&name.len())
}

/// From these places in the name: the places where one of the ways through the pattern can end.
fn either(pattern: &[u8], name: &[u8], from: &[usize]) -> Vec<usize> {
    let mut ends: Vec<usize> = split(pattern).into_iter().flat_map(|way| one_way(way, name, from)).collect();
    ends.sort_unstable();
    ends.dedup();
    ends
}

/// How long the first part of a pattern is: a letter, or what is in brackets.
fn part(pattern: &[u8]) -> usize {
    let mut depth = 0;
    let mut at = 0;
    while at < pattern.len() {
        match pattern[at] {
            b'\\' => at += 1,
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'[' => at += pattern[at..].iter().position(|b| *b == b']').unwrap_or(pattern.len()),
            _ => {}
        }
        at += 1;
        if depth == 0 {
            break;
        }
    }
    at.min(pattern.len())
}

fn split(pattern: &[u8]) -> Vec<&[u8]> {
    let (mut ways, mut begin, mut at) = (Vec::new(), 0, 0);
    while at < pattern.len() {
        if pattern[at] == b'|' {
            ways.push(&pattern[begin..at]);
            begin = at + 1;
        }
        at += part(&pattern[at..]);
    }
    ways.push(&pattern[begin..]);
    ways
}

fn one_way(mut way: &[u8], name: &[u8], from: &[usize]) -> Vec<usize> {
    let mut places = from.to_vec();
    while !way.is_empty() && !places.is_empty() {
        let (first, rest) = way.split_at(part(way));
        let next = |places: &[usize]| step(first, name, places);
        (way, places) = match rest.first() {
            Some(b'?') => (&rest[1..], [next(&places), places].concat()),
            Some(sign @ (b'*' | b'+')) => {
                let mut all = if *sign == b'*' { places.clone() } else { vec![] };
                let mut new = next(&places);
                while !new.is_empty() {
                    new.retain(|p| !all.contains(p));
                    all.extend(&new);
                    new = next(&new);
                }
                (&rest[1..], all)
            }
            _ => (rest, next(&places)),
        };
        places.sort_unstable();
        places.dedup();
    }
    places
}

fn step(part: &[u8], name: &[u8], from: &[usize]) -> Vec<usize> {
    let one = |fits: &dyn Fn(u8) -> bool| from.iter().filter(|at| name.get(**at).is_some_and(|b| fits(*b))).map(|at| at + 1).collect();
    match part {
        [b'(', inside @ .., b')'] => either(inside, name, from),
        [b'[', set @ .., b']'] => one(&|b| in_set(set, b)),
        [b'.'] => one(&|_| true),
        [b'\\', letter] | [letter] => one(&|b| b == letter.to_ascii_lowercase()),
        _ => vec![],
    }
}

fn in_set(set: &[u8], byte: u8) -> bool {
    match set {
        [from, b'-', to, rest @ ..] => (*from..=*to).contains(&byte) || in_set(rest, byte),
        [one, rest @ ..] => *one == byte || in_set(rest, byte),
        [] => false,
    }
}

/// Does the whole path or name fit? pattern: like those of `find`, where a * also stands for a /. Knows only * and [a-z].
pub fn path_fits(pattern: &str, name: &[u8]) -> bool {
    let pattern = pattern.as_bytes();
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    loop {
        let set = pattern.get(p).filter(|b| **b == b'[').and_then(|_| pattern[p..].iter().position(|b| *b == b']'));
        let fits = match (pattern.get(p), name.get(n)) {
            (None, None) => return true,
            (Some(b'*'), _) => {
                star = Some((p + 1, n));
                p += 1;
                continue;
            }
            (Some(b'['), Some(b)) if set.is_some_and(|end| in_set(&pattern[p + 1..p + end], *b)) => set.map(|end| end + 1),
            (Some(a), Some(b)) if a == b && *a != b'[' => Some(1),
            _ => None,
        };
        match (fits, star) {
            (Some(size), _) => (p, n) = (p + size, n + 1),
            // the last star takes one letter more
            (None, Some((after, begin))) if begin < name.len() => {
                star = Some((after, begin + 1));
                (p, n) = (after, begin + 1);
            }
            _ => return false,
        }
    }
}

/// Is this a name of letters, digits and some other signs? first: the signs that it can also begin with. more: those that can come later. most:
/// letters. For every word from outside that goes to a program: nothing of it can be read as an option, a path or a second word.
pub fn is_name(name: &str, first: &str, more: &str, most: usize) -> bool {
    let begins = name.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric() || first.as_bytes().contains(&b));
    begins && name.len() <= most && name.bytes().all(|b| b.is_ascii_alphanumeric() || first.as_bytes().contains(&b) || more.as_bytes().contains(&b))
}

/// Only digits, and not more than that many.
pub fn is_number(text: &str, most: usize) -> bool {
    (1..=most).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_from_outside() {
        for (name, fits) in
            [("a", true), ("a-b.c", true), ("9", true), ("_a", true), ("abcdef", false), ("", false), ("-a", false), (".a", false), ("a/b", false)]
        {
            assert_eq!(is_name(name, "_", "-.", 5), fits, "{name}");
        }
        for (name, fits) in [("é", false), ("a b", false), ("a\n", false), ("a;", false), ("$a", false), ("a_", true)] {
            assert_eq!(is_name(name, "_", "-.", 5), fits, "{name}");
        }
        assert!(is_number("007", 3) && !["", "1234", "-1", "+1", "1 ", "a"].into_iter().any(|text| is_number(text, 3)));
    }

    #[test]
    fn names_of_packages() {
        for (pattern, yes, no) in [
            ("grub.*|init", &["grub", "GRUB2-efi", "init"][..], &["xgrub", "inits", "", "ini"][..]),
            ("kernel-(core|rt.*)|kernel", &["kernel", "kernel-core", "kernel-rt", "kernel-rt-core"], &["kernel-", "kernel-devel", "kernel-core-x"]),
            ("wpa_?supplicant", &["wpasupplicant", "wpa_supplicant"], &["wpa__supplicant", "wpa-supplicant"]),
            (".*-release(-.*)?", &["fedora-release", "fedora-release-kde", "-release"], &["release", "fedora-releases"]),
            ("python3[.0-9]*-(base|minimal)", &["python3-base", "python3.12-minimal"], &["python3.x-base", "python3"]),
            ("linux[0-9]+", &["linux612"], &["linux", "linux6a"]),
            (
                "(rtl|r8)[0-9][0-9a-z]*(-.*)?-dkms(-git)?",
                &["rtl8821ce-dkms-git", "r8168-dkms", "rtl88x2bu-x-dkms"],
                &["rtl-dkms", "r8168", "r8168-dkms-x"],
            ),
            ("a\\.b", &["a.b"], &["axb"]),
            ("(a|b)*c", &["c", "abbac"], &["abba", "xc"]),
            ("((a*)*b)*", &["", "aabab"], &["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaac"]),
        ] {
            for name in yes {
                assert!(fits(pattern, name), "{pattern} {name}");
            }
            for name in no {
                assert!(!fits(pattern, name), "{pattern} {name}");
            }
        }
    }

    #[test]
    fn names_of_files() {
        for (pattern, yes, no) in [
            ("*/ssh-*", &["/tmp/ssh-", "/tmp/a/ssh-x/b"][..], &["/tmp/xssh-1", "ssh-1"][..]),
            ("*.sw[a-p]", &[".a.swp", ".swa"], &["a.swq", "a.sw", "a.swpx"]),
            ("*/.X*-lock", &["/tmp/.X0-lock", "/tmp/.Xa/b-lock"], &["/tmp/.X0-loc", "/tmp/X0-lock"]),
            ("*a*b*c", &["abc", "xaabbcc", "abcabc"], &["acb", "abcd"]),
            ("krb5cc*", &["krb5cc", "krb5cc_1000"], &["xkrb5cc"]),
        ] {
            for name in yes {
                assert!(path_fits(pattern, name.as_bytes()), "{pattern} {name}");
            }
            for name in no {
                assert!(!path_fits(pattern, name.as_bytes()), "{pattern} {name}");
            }
        }
        assert!(path_fits("*/x*", b"/\xff/x\xfe"));
    }
}
